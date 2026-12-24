//! The bus side of a bridge: one raw endpoint and one compiled plan per route. One thread
//! uses it.

use hypha_fieldbus::manifest::Direction;
use hypha_fieldbus::{CrcMismatch, Health, InputVerdict, Plan, Route, TranslateError};
use hypha_sdk::{BusNode, MAX_QUEUE, RawPublisher, RawSubscriber, SubscriberOptions};

use crate::health::{Check, Level};
use crate::route::{compile_plan, live_schema};
use crate::{Cause, Refused};

/// A route's place in an [`EndpointManager`]. Never reused.
pub type RouteId = usize;

/// The counters of one route. Each only grows. The plugin interface reads it as
/// `HyphaGatewayCounters`.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct RouteCounters {
    /// Bus messages an outgoing route translated.
    pub received: u64,
    /// Messages or datasets translated and passed on.
    pub forwarded: u64,
    /// Inputs refused: size, integrity, range, a fieldbus error.
    pub refused: u64,
    /// Cycles a route held back: its input was silent or stagnant.
    pub stale: u64,
}

/// One refused input of a route.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refusal {
    /// The plan refused a fieldbus dataset.
    Dataset(TranslateError),
    /// The CRC of a fieldbus dataset did not match.
    Crc(CrcMismatch),
    /// The plan refused a bus message.
    Message(TranslateError),
    /// The bus gave a message that could not be read.
    Receive,
    /// The bus did not take a message, for want of memory for example.
    Publish,
    /// The bridge refused an input of its fieldbus side.
    Fieldbus,
}

/// The refused inputs of one route by cause. Each count only grows, and their sum is
/// [`RouteCounters::refused`].
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Refusals {
    /// Inputs of the wrong size.
    pub size: u64,
    /// Datasets whose CRC did not match.
    pub crc: u64,
    /// Inputs with a value its target cannot hold.
    pub range: u64,
    /// Inputs that end inside a field, or have bytes after the message.
    pub malformed: u64,
    /// Bus messages that could not be read, and messages the bus did not take.
    pub bus: u64,
    /// Refusals the bridge counted on its fieldbus side.
    pub fieldbus: u64,
    /// The newest refusal and the time of it on the scheduling clock, in nanoseconds.
    pub last: Option<(Refusal, i64)>,
}

impl Refusals {
    fn count(&mut self, refusal: Refusal) {
        let counter = match refusal {
            Refusal::Crc(_) => &mut self.crc,
            Refusal::Receive | Refusal::Publish => &mut self.bus,
            Refusal::Fieldbus => &mut self.fieldbus,
            Refusal::Dataset(error) | Refusal::Message(error) => match error {
                TranslateError::SizeMismatch { .. } => &mut self.size,
                TranslateError::Integrity => &mut self.crc,
                TranslateError::OutOfRange { .. } => &mut self.range,
                TranslateError::Truncated
                | TranslateError::TrailingBytes
                | TranslateError::OutputTooSmall { .. } => &mut self.malformed,
            },
        };
        *counter = counter.saturating_add(1);
        self.last = Some((refusal, hypha_sdk::clock::scheduling_now_nanos()));
    }
}

/// What one open route reports: its counters, its refusals, and the health of its bus
/// input.
#[derive(Debug, Clone, Copy)]
pub struct RouteReport<'route> {
    /// The route's id.
    pub id: RouteId,
    /// The route.
    pub route: &'route Route,
    /// Its counters.
    pub counters: RouteCounters,
    /// Its refusals by cause.
    pub refusals: Refusals,
    /// The health of an outgoing route's bus input; `None` for an incoming route.
    pub input: Option<Health>,
}

/// Why [`EndpointManager::publish`] passed nothing on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PublishError {
    /// The id names no incoming route.
    NotIncoming,
    /// The plan refused the dataset. The route counted it.
    Dataset(TranslateError),
    /// The bus refused the message. The route counted it.
    Transport,
}

/// The bus endpoint of a route.
enum Port {
    /// An incoming route publishes.
    Publisher(RawPublisher),
    /// An outgoing route subscribes and keeps its newest message until the bridge's cycle.
    Subscriber { subscriber: RawSubscriber, inbox: Vec<u8>, fresh: bool },
}

struct Endpoint {
    route: Route,
    plan: Plan,
    port: Port,
    /// The last valid dataset of an outgoing route.
    dataset: Vec<u8>,
    /// Where a translation is written, so a refused one leaves `dataset` whole.
    scratch: Vec<u8>,
    dataset_valid: bool,
    counters: RouteCounters,
    refusals: Refusals,
}

impl Endpoint {
    /// Count one refused input and keep it as the newest.
    fn refuse(&mut self, refusal: Refusal) {
        self.counters.refused = self.counters.refused.saturating_add(1);
        self.refusals.count(refusal);
    }

    /// The health of an outgoing route's bus input: waiting while it holds no valid dataset.
    fn health(&self) -> Health {
        if self.dataset_valid {
            self.plan.health(hypha_sdk::clock::scheduling_now_nanos())
        } else {
            Health::WAITING
        }
    }

    /// Keep the newest waiting bus message of an outgoing route. A frame that cannot be read
    /// is counted and passed over. A transport that fails takes no frame, so the errors of one
    /// drain are bounded.
    fn drain(&mut self) {
        let mut errors = 0..MAX_QUEUE;
        loop {
            let Port::Subscriber { subscriber, inbox, fresh } = &mut self.port else {
                return;
            };
            match subscriber.try_receive() {
                Ok(Some(sample)) => {
                    if let Some(bytes) = sample.bytes() {
                        // The vector keeps its capacity: a steady stream allocates nothing
                        // after its largest message.
                        inbox.clear();
                        inbox.extend_from_slice(bytes);
                        *fresh = true;
                    }
                }
                Ok(None) => return,
                Err(_) => {
                    self.refuse(Refusal::Receive);
                    if errors.next().is_none() {
                        return;
                    }
                }
            }
        }
    }
}

/// The routes of a bridge and their bus endpoints.
pub struct EndpointManager<'bus> {
    node: &'bus BusNode,
    endpoints: Vec<Option<Endpoint>>,
}

impl<'bus> EndpointManager<'bus> {
    /// A manager of routes on `node`, with no route yet.
    #[must_use]
    pub const fn new(node: &'bus BusNode) -> Self {
        Self { node, endpoints: Vec::new() }
    }

    /// Compile `route` and open its bus endpoint: a raw publisher for an incoming route, a
    /// raw subscriber with a queue of `qos_depth` samples (0: the default) for an outgoing
    /// one.
    ///
    /// # Errors
    /// [`Cause::NotReady`] when no live stream has opened the topic yet, [`Cause::Config`]
    /// for a route its schema refuses or a depth above the largest queue, and
    /// [`Cause::Backend`] when the bus refuses the endpoint.
    pub fn add(&mut self, route: &Route) -> Result<RouteId, Refused> {
        let plan = compile_plan(self.node, route)?;
        let schema = plan.schema();
        let topic = &route.shm_topic;
        let (port, scratch) = match route.direction {
            Direction::In => {
                let publisher = self
                    .node
                    .publish_raw(topic, &schema.data_type, &schema.md5, &schema.definition)
                    .map_err(|error| Refused::of_route(route, Cause::Backend, &error))?;
                (Port::Publisher(publisher), vec![0; plan.message_len()])
            }
            Direction::Out => {
                if route.qos_depth > MAX_QUEUE {
                    let reason = format!("qos_depth {} is above {MAX_QUEUE}", route.qos_depth);
                    return Err(Refused::of_route(route, Cause::Config, &reason));
                }
                let options = SubscriberOptions::default().keeping(route.qos_depth);
                let subscriber = self
                    .node
                    .subscribe_raw_with_schema(topic, &schema.data_type, &schema.md5, options)
                    .map_err(|error| self.subscribe_refusal(route, &error))?;
                (
                    Port::Subscriber { subscriber, inbox: Vec::new(), fresh: false },
                    vec![0; plan.dataset_size()],
                )
            }
        };
        let dataset = match route.direction {
            Direction::In => Vec::new(),
            Direction::Out => vec![0; plan.dataset_size()],
        };
        let id = self.endpoints.len();
        self.endpoints.push(Some(Endpoint {
            route: route.clone(),
            plan,
            port,
            dataset,
            scratch,
            dataset_valid: false,
            counters: RouteCounters::default(),
            refusals: Refusals::default(),
        }));
        Ok(id)
    }

    /// The refusal of a subscription. The stream may have closed since its schema was read:
    /// then the route waits, as it does before the stream opens.
    fn subscribe_refusal(&self, route: &Route, error: &str) -> Refused {
        let cause = match live_schema(self.node, route) {
            Ok(None) => Cause::NotReady,
            _ => Cause::Backend,
        };
        Refused::of_route(route, cause, error)
    }

    /// Close the route's endpoint and release its plan. False for an unknown id.
    pub fn remove(&mut self, id: RouteId) -> bool {
        self.endpoints.get_mut(id).and_then(Option::take).is_some()
    }

    /// The routes that are open.
    #[must_use]
    pub fn size(&self) -> usize {
        self.endpoints.iter().flatten().count()
    }

    fn find(&self, id: RouteId) -> Option<&Endpoint> {
        self.endpoints.get(id)?.as_ref()
    }

    fn find_mut(&mut self, id: RouteId) -> Option<&mut Endpoint> {
        self.endpoints.get_mut(id)?.as_mut()
    }

    /// The route of `id`, or `None` for an unknown id.
    #[must_use]
    pub fn route(&self, id: RouteId) -> Option<&Route> {
        self.find(id).map(|endpoint| &endpoint.route)
    }

    /// The bytes of the route's dataset, 0 for an unknown id.
    #[must_use]
    pub fn dataset_size(&self, id: RouteId) -> usize {
        self.find(id).map_or(0, |endpoint| endpoint.plan.dataset_size())
    }

    /// Incoming route: translate `dataset` into one message and publish it.
    ///
    /// # Errors
    /// [`PublishError::Dataset`] for a refused dataset (counted),
    /// [`PublishError::Transport`] when the bus refuses the message (counted), and
    /// [`PublishError::NotIncoming`] for an unknown or outgoing route.
    pub fn publish(&mut self, id: RouteId, dataset: &[u8]) -> Result<(), PublishError> {
        let endpoint = self.find_mut(id).ok_or(PublishError::NotIncoming)?;
        let Port::Publisher(publisher) = &mut endpoint.port else {
            return Err(PublishError::NotIncoming);
        };
        // Translate before taking a shared-memory loan, so a refused or foreign dataset
        // never touches the transport pool.
        let translated = endpoint
            .plan
            .execute_rx(dataset, &mut endpoint.scratch)
            .and_then(|written| endpoint.scratch.get(..written).ok_or(TranslateError::Truncated));
        let message = match translated {
            Ok(message) => message,
            Err(error) => {
                // The plan names a failed CRC only; a diagnostic wants its two values.
                let mismatch = (error == TranslateError::Integrity)
                    .then(|| endpoint.plan.crc_mismatch(dataset))
                    .flatten();
                endpoint.refuse(mismatch.map_or(Refusal::Dataset(error), Refusal::Crc));
                return Err(PublishError::Dataset(error));
            }
        };
        if !publisher.publish(message) {
            endpoint.refuse(Refusal::Publish);
            return Err(PublishError::Transport);
        }
        endpoint.counters.forwarded = endpoint.counters.forwarded.saturating_add(1);
        Ok(())
    }

    /// Outgoing route: the dataset of the newest bus message, translated once per message.
    ///
    /// # Errors
    /// The health of the route's bus input while it is not usable: `NeverArrived` before
    /// the first accepted message, after a refused message, after
    /// [`EndpointManager::invalidate`] and for an unknown or incoming route. A stale or
    /// stagnant cycle is counted as stale.
    pub fn output(&mut self, id: RouteId) -> Result<&[u8], Health> {
        let endpoint = self.find_mut(id).ok_or(Health::WAITING)?;
        endpoint.drain();
        let Port::Subscriber { inbox, fresh, .. } = &mut endpoint.port else {
            return Err(Health::WAITING);
        };
        if std::mem::take(fresh) {
            let now = hypha_sdk::clock::scheduling_now_nanos();
            match endpoint.plan.execute_tx(inbox, &mut endpoint.scratch, now) {
                Ok(_) => {
                    std::mem::swap(&mut endpoint.dataset, &mut endpoint.scratch);
                    endpoint.dataset_valid = true;
                    endpoint.counters.received = endpoint.counters.received.saturating_add(1);
                }
                Err(error) => {
                    // The newest message is not sendable, so the older dataset no longer
                    // stands for the topic: the route waits for the next accepted message.
                    endpoint.dataset_valid = false;
                    endpoint.refuse(Refusal::Message(error));
                }
            }
        }
        let health = endpoint.health();
        if health.usable() {
            return Ok(&endpoint.dataset);
        }
        if health.verdict != InputVerdict::NeverArrived {
            endpoint.counters.stale = endpoint.counters.stale.saturating_add(1);
        }
        Err(health)
    }

    /// Outgoing route: drop the cached dataset and any waiting message, so
    /// [`EndpointManager::output`] waits for a new message.
    pub fn invalidate(&mut self, id: RouteId) {
        if let Some(endpoint) = self.find_mut(id) {
            endpoint.drain();
            endpoint.dataset_valid = false;
            if let Port::Subscriber { fresh, .. } = &mut endpoint.port {
                *fresh = false;
            }
        }
    }

    fn count(&mut self, id: RouteId, counter: impl FnOnce(&mut RouteCounters) -> &mut u64) {
        if let Some(endpoint) = self.find_mut(id) {
            let value = counter(&mut endpoint.counters);
            *value = value.saturating_add(1);
        }
    }

    /// Count one outgoing dataset handed to the fieldbus.
    pub fn count_forwarded(&mut self, id: RouteId) {
        self.count(id, |counters| &mut counters.forwarded);
    }

    /// Count one refusal of the route's fieldbus side.
    pub fn count_refused(&mut self, id: RouteId) {
        if let Some(endpoint) = self.find_mut(id) {
            endpoint.refuse(Refusal::Fieldbus);
        }
    }

    /// Count one cycle the route's fieldbus input was silent or timed out.
    pub fn count_stale(&mut self, id: RouteId) {
        self.count(id, |counters| &mut counters.stale);
    }

    /// The counters of `id`; all zero for an unknown id.
    #[must_use]
    pub fn counters(&self, id: RouteId) -> RouteCounters {
        self.find(id).map_or_else(RouteCounters::default, |endpoint| endpoint.counters)
    }

    /// The refusals of `id` by cause; all zero for an unknown id.
    #[must_use]
    pub fn refusals(&self, id: RouteId) -> Refusals {
        self.find(id).map_or_else(Refusals::default, |endpoint| endpoint.refusals)
    }

    /// What each open route reports, in the order of their ids.
    pub fn reports(&self) -> impl Iterator<Item = RouteReport<'_>> {
        self.endpoints.iter().enumerate().filter_map(|(id, endpoint)| {
            let endpoint = endpoint.as_ref()?;
            let outgoing = matches!(endpoint.port, Port::Subscriber { .. });
            Some(RouteReport {
                id,
                route: &endpoint.route,
                counters: endpoint.counters,
                refusals: endpoint.refusals,
                input: outgoing.then(|| endpoint.health()),
            })
        })
    }

    /// The health of all open routes as one check, `gateway/routes`: the supervision of
    /// the outgoing bus inputs, and the totals.
    #[must_use]
    pub fn supervision_health(&self) -> Check {
        let mut totals = RouteCounters::default();
        let mut stale = Vec::new();
        let mut waiting = Vec::new();
        for endpoint in self.endpoints.iter().flatten() {
            totals.forwarded = totals.forwarded.saturating_add(endpoint.counters.forwarded);
            totals.refused = totals.refused.saturating_add(endpoint.counters.refused);
            totals.stale = totals.stale.saturating_add(endpoint.counters.stale);
            if matches!(endpoint.port, Port::Publisher(_)) {
                continue;
            }
            let name = &endpoint.route.name;
            let health = endpoint.health();
            if health.verdict == InputVerdict::Stale {
                stale.push(format!("{name}(silent)"));
            } else if health.stagnant {
                stale.push(format!("{name}(stagnant)"));
            } else if health.verdict == InputVerdict::NeverArrived {
                waiting.push(name.clone());
            }
        }
        let stats = format!(
            "routes={} fwd={} ref={} stale={}",
            self.size(),
            totals.forwarded,
            totals.refused,
            totals.stale
        );
        let (level, summary) = if !stale.is_empty() {
            (Level::Stale, format!("unhealthy: {}", stale.join(", ")))
        } else if !waiting.is_empty() {
            (Level::Warn, format!("waiting: {}", waiting.join(", ")))
        } else {
            (Level::Ok, "ok".to_owned())
        };
        let message = format!("{summary} ({stats})");
        Check::new("gateway/routes", level, message)
    }
}

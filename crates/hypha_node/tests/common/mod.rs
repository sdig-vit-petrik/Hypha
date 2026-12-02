//! The fixture of the runtime tests: a node on the test's bus domain, its `WaitSet`, its
//! ports, and cycles whose step counts itself. A test calls these helpers rather than the
//! registration functions, so a changed signature is absorbed here once.
//!
//! A step here cannot read its image: the safe step handler takes raw pointers. A test
//! reads what a step saw from the cycle's snapshots ([`Cycle::binding`]).

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError};
use std::time::{Duration, Instant};

use hypha_node::cycle::{
    HyphaCycleBindingOptions, HyphaCycleBindingView, HyphaCycleEmission, HyphaCycleImage,
    HyphaCycleInputMode, HyphaCycleTime, HyphaInputSupervisionRequest, HyphaInputSupervisionResult,
};
use hypha_node::safe::{
    self, CallbackAction, CycleId, CycleSnapshots, CycleStepHandler, Declaration, Error,
    HyphaInputSource, HyphaNode, HyphaPublisher, HyphaSubscriber, HyphaWaitSet,
    HyphaWaitSetRunReport, PayloadCapacity, PublisherSettings, QosPolicy, QosRequest,
    SubscriberIdentity, SubscriberSettings, WaitSetLease,
};

pub(crate) const MS: u64 = 1_000_000;
pub(crate) const TYPE: &str = "std_msgs/Counter";
pub(crate) const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";
/// How long [`run_until`] runs before it calls the wait a hang. Only a hang reaches it: a
/// loaded host may take seconds, and a tighter bound would test its speed (#64).
const HANG_LIMIT: Duration = Duration::from_secs(60);

/// Simulated time is process-wide: under `cargo test` the cases of this binary take turns.
static SERIAL: Mutex<()> = Mutex::new(());

/// One node of a test, destroyed with the fixture. It holds the binary's turn.
pub(crate) struct Bus {
    pub(crate) node: Arc<HyphaNode>,
    /// Whether the test put the process on simulated time, which the drop ends.
    simulated: bool,
    /// Held by the first node of a test; a peer node shares its turn.
    _serial: Option<MutexGuard<'static, ()>>,
}

impl Bus {
    /// A node on host time without a parameter file.
    pub(crate) fn new(label: &str) -> Self {
        Self::create(label, None, true)
    }

    /// A second node of the same test, on host time.
    pub(crate) fn peer(label: &str) -> Self {
        Self::create(label, None, false)
    }

    /// A node on host time whose parameter file is `table`.
    pub(crate) fn with_parameters(label: &str, table: &str) -> Self {
        Self::create(label, Some(table), true)
    }

    /// A node created on simulated time, in the replay lockstep when `lockstep`: it reads
    /// `/clock`. The variables are set for the creation only.
    pub(crate) fn on_clock_topic(label: &str, lockstep: bool) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
        hypha_testkit::set_env("HYPHA_ENABLE_LOCKSTEP", if lockstep { "1" } else { "0" });
        let node = safe::node_create(&hypha_testkit::unique_name(label), None, None);
        hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
        hypha_testkit::remove_env("HYPHA_ENABLE_LOCKSTEP");
        Self {
            node: node.expect("a node on simulated time"),
            simulated: false,
            _serial: Some(serial),
        }
    }

    /// A node on host time whose clock the test then sets to `start_nanos` of simulated
    /// time, by hand.
    pub(crate) fn simulated(label: &str, start_nanos: i64) -> Self {
        let mut bus = Self::create(label, None, true);
        safe::clock_enable_sim_time(0).expect("simulated time");
        bus.simulated = true;
        set_clock(start_nanos);
        bus
    }

    /// A node; `first` takes the binary's turn.
    fn create(label: &str, table: Option<&str>, first: bool) -> Self {
        let serial = first.then(|| SERIAL.lock().unwrap_or_else(PoisonError::into_inner));
        let name = hypha_testkit::unique_name(label);
        let file = table.map(|text| {
            let path = std::env::temp_dir().join(format!("{name}.toml"));
            std::fs::write(&path, text).expect("the parameter file");
            path
        });
        let path = file.as_ref().map(|path| path.to_string_lossy().into_owned());
        let node = safe::node_create(&name, path.as_deref(), None);
        if let Some(file) = file {
            std::fs::remove_file(file).unwrap_or_default();
        }
        Self { node: node.expect("a test node"), simulated: false, _serial: serial }
    }

    /// The node's `WaitSet`, lent until the lease drops.
    pub(crate) fn lease(&self) -> WaitSetLease<'_> {
        safe::node_default_waitset(&self.node).expect("the default WaitSet")
    }

    /// The turns the node's `WaitSet` has run (`node.sweeps`).
    pub(crate) fn sweeps(&self) -> u64 {
        let mut sweeps = None;
        safe::node_metrics(Some(&self.node), &mut |name, value| {
            if name == "node.sweeps" {
                sweeps = Some(value);
            }
        });
        sweeps.expect("the node counts its sweeps")
    }

    /// A publisher of `topic` under the test policy, with a payload bound of `bound`
    /// bytes (zero: growable) and `loans` loans (zero: the default).
    pub(crate) fn publisher(&self, topic: &str, bound: usize, loans: u32) -> HyphaPublisher {
        let payload =
            if bound == 0 { PayloadCapacity::Growable } else { PayloadCapacity::Bounded(bound) };
        let policy = QosPolicy::new("test_deep", 32, 32, 32);
        let declaration =
            Declaration { request: QosRequest::Declared(policy), payload, initial_payload: 0 };
        let settings = PublisherSettings { latch: false, loaned_samples: loans, declaration };
        safe::publish_with_qos(&self.node, topic, TYPE, MD5, "", settings).expect("a publisher")
    }

    /// A subscriber of `topic`, or of every topic a `**` pattern matches, `depth` deep.
    pub(crate) fn subscriber(&self, topic: &str, depth: usize) -> Arc<HyphaSubscriber> {
        let identity =
            SubscriberIdentity { data_type: TYPE, expected_md5: Some(MD5), definition: "" };
        let settings = SubscriberSettings {
            depth,
            no_publisher_warning_after_nanos: 0,
            request: QosRequest::Undeclared,
        };
        safe::subscribe_typed(&self.node, topic, &identity, settings).expect("a subscriber")
    }

    /// A fresh topic with its publisher and a subscriber `depth` deep.
    pub(crate) fn topic(&self, depth: usize) -> (String, HyphaPublisher, Arc<HyphaSubscriber>) {
        let topic = format!("/{}", hypha_testkit::unique_name("topic"));
        let publisher = self.publisher(&topic, 0, 0);
        (topic.clone(), publisher, self.subscriber(&topic, depth))
    }

    /// Attach the supervision of `port` to binding `index`: `(silence, stagnation)` are the
    /// checks the port declares, and it reads its topic from its table.
    pub(crate) fn supervise(
        &self,
        set: &HyphaWaitSet,
        cycle: &Cycle,
        index: u32,
        port: &str,
        checks: (bool, bool),
    ) -> Result<Option<HyphaInputSupervisionResult>, (Error, String)> {
        let request = HyphaInputSupervisionRequest {
            node: std::ptr::null(),
            name: std::ptr::null(),
            name_len: 0,
            unsupervised: u8::from(!checks.0),
            check_stagnation: u8::from(checks.1),
            takes_topic: 1,
        };
        safe::cycle_bind_input_supervision(set, cycle.id, &self.node, &request, port, index)
    }
}

impl Drop for Bus {
    fn drop(&mut self) {
        safe::node_destroy(&self.node);
        if self.simulated {
            safe::clock_disable_sim_time();
        }
    }
}

/// Set the simulated clock.
pub(crate) fn set_clock(nanos: i64) {
    safe::clock_set_sim_time(nanos).expect("the simulated clock moves");
}

/// Send `bytes` as one frame.
pub(crate) fn send(publisher: &HyphaPublisher, bytes: &[u8]) {
    let mut loan = safe::publisher_loan_frame(publisher, bytes.len()).expect("a loan");
    loan.payload_mut().expect("the loan's bytes").copy_from_slice(bytes);
    safe::loan_send(loan, -1).expect("a send");
}

/// An input source of `set` over `subscriber`; `None` is an unwired input.
pub(crate) fn source(
    set: &HyphaWaitSet,
    subscriber: Option<Arc<HyphaSubscriber>>,
) -> HyphaInputSource {
    *safe::input_source_create(set, subscriber).map_err(|(error, _)| error).expect("a source")
}

/// The binding options of a required input in `mode` that takes `per_step` samples a step.
pub(crate) fn options(mode: HyphaCycleInputMode, per_step: usize) -> HyphaCycleBindingOptions {
    HyphaCycleBindingOptions { mode: mode as u32, max_samples_per_iteration: per_step, optional: 0 }
}

/// A cycle of a test: its id, the snapshots its binding views come from, and its steps.
pub(crate) struct Cycle {
    pub(crate) id: CycleId,
    snapshots: Arc<OnceLock<Arc<CycleSnapshots>>>,
    steps: Arc<AtomicU64>,
}

impl Cycle {
    /// The steps that ran.
    pub(crate) fn steps(&self) -> u64 {
        self.steps.load(Ordering::SeqCst)
    }

    fn snapshots(&self) -> &CycleSnapshots {
        self.snapshots.get().expect("the cycle's snapshots")
    }

    /// Binding `index` as the last finished step saw it.
    pub(crate) fn binding(&self, index: u32) -> HyphaCycleBindingView {
        self.try_binding(index).expect("a binding view")
    }

    pub(crate) fn try_binding(&self, index: u32) -> Result<HyphaCycleBindingView, Error> {
        safe::cycle_binding(self.snapshots(), index)
    }

    /// Bind `input` in `mode`, taking `per_step` samples a step.
    pub(crate) fn bind(
        &self,
        set: &HyphaWaitSet,
        input: &HyphaInputSource,
        mode: HyphaCycleInputMode,
        per_step: usize,
    ) -> Result<u32, Error> {
        safe::cycle_bind_input(set, self.id, input, &options(mode, per_step))
    }
}

/// The step of a test cycle: it counts itself and gives the answer of `answer`, which gets
/// the step's number from 1.
struct Counted<F> {
    steps: Arc<AtomicU64>,
    answer: F,
}

impl<F: FnMut(u64) -> CallbackAction + Send> CycleStepHandler for Counted<F> {
    fn step(
        &mut self,
        _image: *const HyphaCycleImage,
        _time: *const HyphaCycleTime,
        _emission: *mut HyphaCycleEmission,
    ) -> CallbackAction {
        let number = self.steps.fetch_add(1, Ordering::SeqCst).saturating_add(1);
        (self.answer)(number)
    }
}

/// A cycle of `period_nanos` (zero: triggered) whose step continues.
pub(crate) fn cycle(set: &HyphaWaitSet, period_nanos: u64) -> Cycle {
    cycle_answering(set, period_nanos, |_| CallbackAction::Continue)
}

/// A cycle whose step gives `answer(step number)`.
pub(crate) fn cycle_answering(
    set: &HyphaWaitSet,
    period_nanos: u64,
    answer: impl FnMut(u64) -> CallbackAction + Send + 'static,
) -> Cycle {
    let name = hypha_testkit::unique_name("cycle");
    try_cycle(set, &name, period_nanos, answer).expect("a cycle")
}

/// A cycle called `name`, or the refusal of its creation.
pub(crate) fn try_cycle(
    set: &HyphaWaitSet,
    name: &str,
    period_nanos: u64,
    answer: impl FnMut(u64) -> CallbackAction + Send + 'static,
) -> Result<Cycle, Error> {
    let steps = Arc::new(AtomicU64::new(0));
    let snapshots = Arc::new(OnceLock::new());
    let (counter, kept) = (Arc::clone(&steps), Arc::clone(&snapshots));
    let adopt = move |_, held: &Arc<CycleSnapshots>| -> Box<dyn CycleStepHandler> {
        kept.get_or_init(|| Arc::clone(held));
        Box::new(Counted { steps: counter, answer })
    };
    let id = safe::cycle_create(set, name, period_nanos, Some(adopt))?;
    Ok(Cycle { id, snapshots, steps })
}

/// Run `set` for `nanos` of host time.
pub(crate) fn run(set: &HyphaWaitSet, nanos: u64) -> HyphaWaitSetRunReport {
    safe::waitset_run(set, Some(Duration::from_nanos(nanos))).expect("a run")
}

/// Run `set` in 10 ms slices until `done` holds; false when only a hang would end it.
pub(crate) fn run_until(set: &HyphaWaitSet, mut done: impl FnMut() -> bool) -> bool {
    let began = Instant::now();
    while !done() {
        if began.elapsed() >= HANG_LIMIT {
            return false;
        }
        run(set, 10 * MS);
    }
    true
}

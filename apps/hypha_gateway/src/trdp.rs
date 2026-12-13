//! The TRDP bridge: the TRDP process-data routes of a manifest over a [`TrdpDriver`]. The
//! driver names no vendor type: an application wraps its stack behind it.

use hypha_fieldbus::Route;
use hypha_fieldbus::manifest::Direction;

use crate::bridge::Bridge;
use crate::endpoints::{EndpointManager, RouteId};
use crate::health::{Check, Level};
use crate::params::EndpointParams;
use crate::{Cause, Refused};

/// One PD port: the `ComId`, its address, its cycle and the bytes of its dataset. The
/// dataset is opaque to the stack: the route's plan writes and reads every field in the
/// route's byte order, so the driver must not marshal it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PdPort {
    /// The `ComId`.
    pub com_id: u32,
    /// The destination of a source; the source or group of a sink.
    pub ip: String,
    /// The send cycle of a source; the receive timeout of a sink.
    pub period_ms: u32,
    /// The bytes of the dataset.
    pub dataset_size: usize,
}

/// What a sink holds.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
#[repr(u8)]
pub enum PdState {
    /// A telegram arrived within the sink's timeout.
    Fresh = 0,
    /// No telegram arrived since the sink opened.
    #[default]
    NoData = 1,
    /// The last telegram is older than the sink's timeout.
    TimedOut = 2,
    /// The stack refused the last telegram (header FCS, version, length).
    Corrupt = 3,
}

/// The outcome of [`TrdpDriver::get`].
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub struct PdReceive {
    /// What the sink holds.
    pub state: PdState,
    /// The dataset bytes of the telegram, also past the buffer's end.
    pub size: usize,
    /// The telegram's sequence counter.
    pub sequence: u32,
}

/// A TRDP PD stack. The bridge calls it from one thread.
pub trait TrdpDriver {
    /// Subscribe to `port`.
    ///
    /// # Errors
    /// The stack's reason.
    fn open_sink(&mut self, port: &PdPort) -> Result<(), String>;

    /// Publish `port`. It sends nothing before the first [`TrdpDriver::put`].
    ///
    /// # Errors
    /// The stack's reason.
    fn open_source(&mut self, port: &PdPort) -> Result<(), String>;

    /// Close the sink or source of `com_id`.
    fn close(&mut self, com_id: u32);

    /// Copy the newest telegram's dataset of the sink `com_id` into `buffer`. When
    /// [`PdReceive::size`] exceeds `buffer`, no byte past it is written.
    fn get(&mut self, com_id: u32, buffer: &mut [u8]) -> PdReceive;

    /// Set the dataset the source `com_id` sends each period from now on, byte for byte.
    ///
    /// # Errors
    /// The stack's reason.
    fn put(&mut self, com_id: u32, dataset: &[u8]) -> Result<(), String>;

    /// Stop the source `com_id` sending until the next put: its peers' timeouts fire.
    fn stop(&mut self, com_id: u32);

    /// Let the stack do its work for one bridge cycle: receive, send, time out.
    fn process(&mut self);
}

struct Port {
    id: RouteId,
    com_id: u32,
    sink: bool,
    sending: bool,
    /// The sequence counter of the telegram published last; `None` after a timeout.
    sequence: Option<u32>,
    last_state: PdState,
    put_failed: bool,
    buffer: Vec<u8>,
}

/// The TRDP routes of a manifest over one driver.
pub struct TrdpBridge {
    driver: Box<dyn TrdpDriver>,
    ports: Vec<Port>,
    last_put_error: String,
}

impl TrdpBridge {
    /// A bridge over `driver`, with no route.
    #[must_use]
    pub fn new(driver: Box<dyn TrdpDriver>) -> Self {
        Self { driver, ports: Vec::new(), last_put_error: String::new() }
    }

    /// Publish the new telegram of a sink, and count what it holds otherwise.
    fn receive(driver: &mut dyn TrdpDriver, port: &mut Port, endpoints: &mut EndpointManager<'_>) {
        let received = driver.get(port.com_id, &mut port.buffer);
        port.last_state = received.state;
        match received.state {
            PdState::NoData => {}
            PdState::TimedOut => {
                port.sequence = None;
                endpoints.count_stale(port.id);
            }
            PdState::Corrupt => endpoints.count_refused(port.id),
            PdState::Fresh => {
                if port.sequence == Some(received.sequence) {
                    return;
                }
                port.sequence = Some(received.sequence);
                // A telegram longer than the buffer is refused before any byte is read. A
                // refused dataset is counted by the manager.
                match port.buffer.get(..received.size) {
                    Some(dataset) => _ = endpoints.publish(port.id, dataset),
                    None => endpoints.count_refused(port.id),
                }
            }
        }
    }
}

impl Drop for TrdpBridge {
    fn drop(&mut self) {
        for port in &self.ports {
            self.driver.close(port.com_id);
        }
    }
}

impl Bridge for TrdpBridge {
    fn kind(&self) -> &'static str {
        "trdp"
    }

    fn add(
        &mut self,
        endpoints: &mut EndpointManager<'_>,
        route: &Route,
    ) -> Result<RouteId, Refused> {
        let max = i64::from(u32::MAX);
        let mut params = EndpointParams::new(route, self.kind());
        let com_id = params.required_int("com_id", 0, max);
        let ip = params.required_string("ip");
        let period_ms = params.required_int("period_ms", 1, max);
        params.finish()?;
        let refuse = |reason: &str| Refused::of_route(route, Cause::Config, reason);
        let com_id = u32::try_from(com_id).map_err(|_| refuse("endpoint: `com_id` is no ComId"))?;
        let period_ms =
            u32::try_from(period_ms).map_err(|_| refuse("endpoint: `period_ms` is no period"))?;
        if ip.is_empty() {
            return Err(refuse("endpoint: `ip` must not be empty"));
        }
        if self.ports.iter().any(|port| port.com_id == com_id) {
            return Err(refuse(&format!("ComId {com_id} is already open")));
        }
        let id = endpoints.add(route)?;
        let dataset_size = endpoints.dataset_size(id);
        let sink = route.direction == Direction::In;
        let port = PdPort { com_id, ip: ip.to_owned(), period_ms, dataset_size };
        let opened =
            if sink { self.driver.open_sink(&port) } else { self.driver.open_source(&port) };
        if let Err(reason) = opened {
            endpoints.remove(id);
            return Err(Refused::of_route(route, Cause::Backend, &reason));
        }
        self.ports.push(Port {
            id,
            com_id,
            sink,
            sending: false,
            sequence: None,
            last_state: PdState::NoData,
            put_failed: false,
            buffer: vec![0; if sink { dataset_size } else { 0 }],
        });
        Ok(id)
    }

    fn remove(&mut self, endpoints: &mut EndpointManager<'_>, id: RouteId) -> bool {
        let Some(at) = self.ports.iter().position(|port| port.id == id) else {
            return false;
        };
        let port = self.ports.remove(at);
        self.driver.close(port.com_id);
        endpoints.remove(id)
    }

    fn cycle(&mut self, endpoints: &mut EndpointManager<'_>) {
        self.driver.process();
        for port in self.ports.iter_mut().filter(|port| port.sink) {
            Self::receive(self.driver.as_mut(), port, endpoints);
        }
        // Put each source's dataset while its bus input is fresh; stop it while it is not.
        for port in self.ports.iter_mut().filter(|port| !port.sink) {
            port.put_failed = false;
            if let Ok(dataset) = endpoints.output(port.id) {
                match self.driver.put(port.com_id, dataset) {
                    Ok(()) => {
                        port.sending = true;
                        endpoints.count_forwarded(port.id);
                        continue;
                    }
                    Err(reason) => {
                        port.put_failed = true;
                        self.last_put_error = reason;
                        endpoints.count_refused(port.id);
                    }
                }
            }
            if port.sending {
                self.driver.stop(port.com_id);
                port.sending = false;
            }
        }
    }

    fn health(&mut self) -> Check {
        let count =
            |wanted: fn(&Port) -> bool| self.ports.iter().filter(|port| wanted(port)).count();
        let sinks = count(|port| port.sink);
        let sources = count(|port| !port.sink);
        let timed_out = count(|port| port.sink && port.last_state == PdState::TimedOut);
        let corrupt = count(|port| port.sink && port.last_state == PdState::Corrupt);
        let no_data = count(|port| port.sink && port.last_state == PdState::NoData);
        let put_errors = count(|port| !port.sink && port.put_failed);
        let stats = format!("sinks={sinks} sources={sources}");
        let (level, summary) = if put_errors > 0 {
            let error = &self.last_put_error;
            (Level::Error, format!("put failed on {put_errors} source(s): {error}"))
        } else if timed_out > 0 {
            (Level::Stale, format!("{timed_out} sink(s) timed out"))
        } else if corrupt > 0 {
            (Level::Warn, format!("{corrupt} sink(s) corrupt"))
        } else if no_data > 0 {
            (Level::Warn, format!("{no_data} sink(s) awaiting data"))
        } else {
            (Level::Ok, "ok".to_owned())
        };
        Check::new("bridge/trdp", level, format!("{summary} ({stats})"))
    }
}

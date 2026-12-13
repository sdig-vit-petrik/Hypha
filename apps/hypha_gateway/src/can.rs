//! The CANopen bridge: the CANopen routes of a manifest over a [`CanOdDriver`]. A route's
//! dataset is its fields' Object Dictionary entries packed in manifest order,
//! little-endian. The driver names no vendor type: an application wraps its stack behind
//! it.

use hypha_fieldbus::Route;
use hypha_fieldbus::field::Endianness;
use hypha_fieldbus::manifest::Direction;

use crate::bridge::Bridge;
use crate::endpoints::{EndpointManager, RouteId};
use crate::health::{Check, Level};
use crate::params::EndpointParams;
use crate::{Cause, Refused};

/// The state of the CAN bus as the stack sees it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[repr(u8)]
pub enum BusState {
    /// The bus works.
    Operational = 0,
    /// Bus-off, a lost node, a stopped stack: no entry is trusted.
    Fault = 1,
}

/// A CANopen stack: Object Dictionary access by index and subindex.
pub trait CanOdDriver {
    /// Open the Object Dictionary of `node_id`.
    ///
    /// # Errors
    /// The stack's reason.
    fn open(&mut self, node_id: u8) -> Result<(), String>;

    /// Close the Object Dictionary of `node_id`.
    fn close(&mut self, node_id: u8);

    /// Read the entry `index`:`subindex` of `node_id` into `value`, all its bytes.
    ///
    /// # Errors
    /// The stack's reason.
    fn read(
        &mut self,
        node_id: u8,
        index: u16,
        subindex: u8,
        value: &mut [u8],
    ) -> Result<(), String>;

    /// Write `value`, little-endian as CANopen stores it, to the entry of `node_id`.
    ///
    /// # Errors
    /// The stack's reason.
    fn write(&mut self, node_id: u8, index: u16, subindex: u8, value: &[u8]) -> Result<(), String>;

    /// The bus state now.
    fn state(&mut self) -> BusState;
}

/// One Object Dictionary entry and its bytes in the route's dataset.
#[derive(Debug, Clone, Copy)]
struct OdEntry {
    index: u16,
    subindex: u8,
    offset: usize,
    size: usize,
}

impl OdEntry {
    fn range(&self) -> std::ops::Range<usize> {
        self.offset..self.offset.saturating_add(self.size)
    }
}

/// The index and subindex of `0xIIII:SS`; the subindex may carry `0x` too.
fn parse_od_address(text: &str) -> Option<(u16, u8)> {
    let (index, subindex) = text.split_once(':')?;
    let index = index.strip_prefix("0x")?;
    let subindex = subindex.strip_prefix("0x").unwrap_or(subindex);
    let hex = |digits: &str| digits.bytes().all(|digit| digit.is_ascii_hexdigit());
    if !hex(index) || !hex(subindex) {
        return None;
    }
    Some((u16::from_str_radix(index, 16).ok()?, u8::from_str_radix(subindex, 16).ok()?))
}

/// The entries of a CANopen route: one whole value per field, no entry twice.
fn od_entries(route: &Route) -> Result<Vec<OdEntry>, String> {
    if route.endianness != Endianness::Little {
        return Err("a CANopen route is little-endian".to_owned());
    }
    if route.fields.is_empty() {
        return Err("a CANopen route requires `[[routes.fields]]` with `address`".to_owned());
    }
    let mut entries: Vec<OdEntry> = Vec::with_capacity(route.fields.len());
    for field in &route.fields {
        let name = format!("field `{}`: ", field.msg);
        let Some(address) = &field.address else {
            return Err(format!("{name}`address` is required"));
        };
        let Some((index, subindex)) = parse_od_address(address) else {
            return Err(format!("{name}`address` = `{address}` is not `0xIIII:SS`"));
        };
        if field.codec.bits.is_some() {
            return Err(format!("{name}a CANopen entry is a whole value, it takes no `bits`"));
        }
        if entries.iter().any(|entry| entry.index == index && entry.subindex == subindex) {
            return Err(format!("{name}reuses CANopen entry `{address}`"));
        }
        let size = field.codec.scalar.width();
        entries.push(OdEntry { index, subindex, offset: field.codec.offset, size });
    }
    Ok(entries)
}

struct Entry {
    route_id: RouteId,
    node_id: u8,
    incoming: bool,
    entries: Vec<OdEntry>,
    dataset: Vec<u8>,
}

/// The CANopen routes of a manifest over one driver. One open node serves every route on
/// it.
pub struct CanBridge {
    driver: Box<dyn CanOdDriver>,
    routes: Vec<Entry>,
    last_bus_fault: bool,
    last_cycle_io_error: bool,
    io_errors: u64,
    last_error: String,
}

impl CanBridge {
    /// A bridge over `driver`, with no route.
    #[must_use]
    pub fn new(driver: Box<dyn CanOdDriver>) -> Self {
        Self {
            driver,
            routes: Vec::new(),
            last_bus_fault: false,
            last_cycle_io_error: false,
            io_errors: 0,
            last_error: String::new(),
        }
    }

    fn node_open(&self, node_id: u8) -> bool {
        self.routes.iter().any(|entry| entry.node_id == node_id)
    }

    fn open_nodes(&self) -> usize {
        let mut nodes: Vec<u8> = self.routes.iter().map(|entry| entry.node_id).collect();
        nodes.sort_unstable();
        nodes.dedup();
        nodes.len()
    }

    fn io_error(&mut self, reason: String) {
        self.last_cycle_io_error = true;
        self.io_errors = self.io_errors.saturating_add(1);
        self.last_error = reason;
    }

    /// Read each entry of an incoming route and publish the dataset. The reasons of the
    /// reads that failed.
    fn read(
        driver: &mut dyn CanOdDriver,
        node: &mut Entry,
        endpoints: &mut EndpointManager<'_>,
    ) -> Vec<String> {
        let mut failures = Vec::new();
        for entry in &node.entries {
            let read = match node.dataset.get_mut(entry.range()) {
                Some(value) => driver.read(node.node_id, entry.index, entry.subindex, value),
                None => Err("an entry lies outside the dataset".to_owned()),
            };
            failures.extend(read.err());
        }
        if failures.is_empty() {
            // A refused dataset is counted by the manager.
            _ = endpoints.publish(node.route_id, &node.dataset);
        } else {
            endpoints.count_refused(node.route_id);
        }
        failures
    }

    /// Write each entry of an outgoing route while its bus input is fresh. The reason of
    /// the first write that failed.
    fn write(
        driver: &mut dyn CanOdDriver,
        node: &Entry,
        endpoints: &mut EndpointManager<'_>,
    ) -> Option<String> {
        let dataset = endpoints.output(node.route_id).ok()?;
        let failure = node.entries.iter().find_map(|entry| {
            let written = match dataset.get(entry.range()) {
                Some(value) => driver.write(node.node_id, entry.index, entry.subindex, value),
                None => Err("an entry lies outside the dataset".to_owned()),
            };
            written.err()
        });
        match failure {
            Some(_) => endpoints.count_refused(node.route_id),
            None => endpoints.count_forwarded(node.route_id),
        }
        failure
    }
}

impl Drop for CanBridge {
    fn drop(&mut self) {
        let mut nodes: Vec<u8> = self.routes.iter().map(|entry| entry.node_id).collect();
        nodes.sort_unstable();
        nodes.dedup();
        for node_id in nodes {
            self.driver.close(node_id);
        }
    }
}

impl Bridge for CanBridge {
    fn kind(&self) -> &'static str {
        "canopen"
    }

    fn add(
        &mut self,
        endpoints: &mut EndpointManager<'_>,
        route: &Route,
    ) -> Result<RouteId, Refused> {
        let mut params = EndpointParams::new(route, self.kind());
        let node_id = params.required_int("node_id", 1, 127);
        params.finish()?;
        let refuse = |reason: &str| Refused::of_route(route, Cause::Config, reason);
        let node_id =
            u8::try_from(node_id).map_err(|_| refuse("endpoint: `node_id` is no node"))?;
        let entries = od_entries(route).map_err(|reason| refuse(&reason))?;
        let opened_here = !self.node_open(node_id);
        if opened_here {
            self.driver
                .open(node_id)
                .map_err(|reason| Refused::of_route(route, Cause::Backend, &reason))?;
        }
        let id = match endpoints.add(route) {
            Ok(id) => id,
            Err(refused) => {
                if opened_here {
                    self.driver.close(node_id);
                }
                return Err(refused);
            }
        };
        self.routes.push(Entry {
            route_id: id,
            node_id,
            incoming: route.direction == Direction::In,
            entries,
            dataset: vec![0; endpoints.dataset_size(id)],
        });
        Ok(id)
    }

    fn remove(&mut self, endpoints: &mut EndpointManager<'_>, id: RouteId) -> bool {
        let Some(at) = self.routes.iter().position(|entry| entry.route_id == id) else {
            return false;
        };
        let node_id = self.routes.remove(at).node_id;
        if !self.node_open(node_id) {
            self.driver.close(node_id);
        }
        endpoints.remove(id)
    }

    fn cycle(&mut self, endpoints: &mut EndpointManager<'_>) {
        self.last_cycle_io_error = false;
        self.last_bus_fault = self.driver.state() == BusState::Fault;
        if self.last_bus_fault {
            // No entry is trusted: drop every cached output and publish nothing.
            for node in &self.routes {
                endpoints.count_stale(node.route_id);
                if !node.incoming {
                    endpoints.invalidate(node.route_id);
                }
            }
            return;
        }
        let mut failures = Vec::new();
        for node in &mut self.routes {
            if node.incoming {
                failures.extend(Self::read(self.driver.as_mut(), node, endpoints));
            } else {
                failures.extend(Self::write(self.driver.as_mut(), node, endpoints));
            }
        }
        for reason in failures {
            self.io_error(reason);
        }
    }

    fn health(&mut self) -> Check {
        let fault = self.last_bus_fault || self.driver.state() == BusState::Fault;
        let stats = format!(
            "routes={} nodes={} io_errors={}",
            self.routes.len(),
            self.open_nodes(),
            self.io_errors
        );
        if fault {
            Check::new("bridge/canopen", Level::Error, format!("bus fault ({stats})"))
        } else if self.last_cycle_io_error {
            Check::new("bridge/canopen", Level::Warn, format!("{} ({stats})", self.last_error))
        } else {
            Check::new("bridge/canopen", Level::Ok, format!("ok ({stats})"))
        }
    }
}

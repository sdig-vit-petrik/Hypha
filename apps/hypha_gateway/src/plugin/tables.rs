//! The tables an adapter fills, and each as the Rust trait the gateway runs: a custom
//! bridge as a [`Bridge`], a TRDP stack as a [`TrdpDriver`], a CANopen stack as a
//! [`CanOdDriver`]. A table with a null function is refused when it is created.

use std::ffi::c_void;

use hypha_fieldbus::Route;

use super::host::{
    HyphaGatewayCheck, HyphaGatewayHost, HyphaGatewayReason, HyphaGatewayRoute, check_handle,
    host_handle, reason_handle, route_handle,
};
use super::{HyphaGatewayText, OK, PLUGIN_REVISION, refusal_of, text};
use crate::bridge::{Bridge, BridgeFactory};
use crate::can::{BusState, CanBridge, CanOdDriver};
use crate::endpoints::{EndpointManager, RouteId};
use crate::health::{Check, Level};
use crate::trdp::{PdPort, PdReceive, PdState, TrdpBridge, TrdpDriver};
use crate::udp::UdpBridge;
use crate::{Cause, Refused};

/// `add` of [`HyphaGatewayBridge`].
pub type AddFn = unsafe extern "C" fn(
    *mut c_void,
    *mut HyphaGatewayHost,
    *const HyphaGatewayRoute,
    *mut u64,
    *mut HyphaGatewayReason,
) -> i32;
/// `destroy` of a table.
pub type DestroyFn = unsafe extern "C" fn(*mut c_void);
/// `open_sink` and `open_source` of [`HyphaGatewayTrdpDriver`].
pub type OpenPortFn =
    unsafe extern "C" fn(*mut c_void, *const HyphaGatewayPdPort, *mut HyphaGatewayReason) -> i32;
/// A create function of [`HyphaGatewayBridgeFactory`], for the table it fills.
pub type CreateFn<Table> =
    unsafe extern "C" fn(*mut c_void, *mut Table, *mut HyphaGatewayReason) -> i32;

/// A bridge of a custom transport, `HyphaGatewayBridge`. The fields are those of
/// `plugin.h`.
#[repr(C)]
#[derive(Clone, Copy)]
#[expect(missing_docs, reason = "`plugin.h` owns the description of each field")]
pub struct HyphaGatewayBridge {
    pub self_: *mut c_void,
    pub add: Option<AddFn>,
    pub remove: Option<unsafe extern "C" fn(*mut c_void, *mut HyphaGatewayHost, u64) -> bool>,
    pub cycle: Option<unsafe extern "C" fn(*mut c_void, *mut HyphaGatewayHost)>,
    pub health: Option<unsafe extern "C" fn(*mut c_void, *mut HyphaGatewayCheck)>,
    pub destroy: Option<DestroyFn>,
}

/// One PD port, `HyphaGatewayPdPort`.
#[repr(C)]
#[expect(missing_docs, reason = "`plugin.h` owns the description of each field")]
pub struct HyphaGatewayPdPort {
    pub com_id: u32,
    pub ip: HyphaGatewayText,
    pub period_ms: u32,
    pub dataset_size: usize,
}

/// The outcome of a TRDP get, `HyphaGatewayPdReceive`.
#[repr(C)]
#[derive(Clone, Copy)]
#[expect(missing_docs, reason = "`plugin.h` owns the description of each field")]
pub struct HyphaGatewayPdReceive {
    pub state: u8,
    pub size: usize,
    pub sequence: u32,
}

/// A TRDP process-data stack, `HyphaGatewayTrdpDriver`.
#[repr(C)]
#[derive(Clone, Copy)]
#[expect(missing_docs, reason = "`plugin.h` owns the description of each field")]
pub struct HyphaGatewayTrdpDriver {
    pub self_: *mut c_void,
    pub open_sink: Option<OpenPortFn>,
    pub open_source: Option<OpenPortFn>,
    pub close: Option<unsafe extern "C" fn(*mut c_void, u32)>,
    pub get:
        Option<unsafe extern "C" fn(*mut c_void, u32, *mut u8, usize) -> HyphaGatewayPdReceive>,
    pub put: Option<
        unsafe extern "C" fn(*mut c_void, u32, *const u8, usize, *mut HyphaGatewayReason) -> i32,
    >,
    pub stop: Option<unsafe extern "C" fn(*mut c_void, u32)>,
    pub process: Option<unsafe extern "C" fn(*mut c_void)>,
    pub destroy: Option<DestroyFn>,
}

/// `read` of [`HyphaGatewayCanDriver`].
pub type CanReadFn =
    unsafe extern "C" fn(*mut c_void, u8, u16, u8, *mut u8, usize, *mut HyphaGatewayReason) -> i32;
/// `write` of [`HyphaGatewayCanDriver`].
pub type CanWriteFn = unsafe extern "C" fn(
    *mut c_void,
    u8,
    u16,
    u8,
    *const u8,
    usize,
    *mut HyphaGatewayReason,
) -> i32;

/// A CANopen stack, `HyphaGatewayCanDriver`.
#[repr(C)]
#[derive(Clone, Copy)]
#[expect(missing_docs, reason = "`plugin.h` owns the description of each field")]
pub struct HyphaGatewayCanDriver {
    pub self_: *mut c_void,
    pub open: Option<unsafe extern "C" fn(*mut c_void, u8, *mut HyphaGatewayReason) -> i32>,
    pub close: Option<unsafe extern "C" fn(*mut c_void, u8)>,
    pub read: Option<CanReadFn>,
    pub write: Option<CanWriteFn>,
    pub state: Option<unsafe extern "C" fn(*mut c_void) -> u8>,
    pub destroy: Option<DestroyFn>,
}

/// One bridge of a gateway, `HyphaGatewayBridgeFactory`. `kind_of_bridge` is its `type`.
#[repr(C)]
#[derive(Clone, Copy)]
#[expect(missing_docs, reason = "`plugin.h` owns the description of each field")]
pub struct HyphaGatewayBridgeFactory {
    pub revision: u32,
    pub kind_of_bridge: u32,
    pub kind: HyphaGatewayText,
    pub context: *mut c_void,
    pub create_bridge: Option<CreateFn<HyphaGatewayBridge>>,
    pub create_trdp: Option<CreateFn<HyphaGatewayTrdpDriver>>,
    pub create_canopen: Option<CreateFn<HyphaGatewayCanDriver>>,
}

/// `HYPHA_GATEWAY_BRIDGE_CUSTOM`.
pub const BRIDGE_CUSTOM: u32 = 0;
/// `HYPHA_GATEWAY_BRIDGE_UDP`.
pub const BRIDGE_UDP: u32 = 1;
/// `HYPHA_GATEWAY_BRIDGE_TRDP`.
pub const BRIDGE_TRDP: u32 = 2;
/// `HYPHA_GATEWAY_BRIDGE_CANOPEN`.
pub const BRIDGE_CANOPEN: u32 = 3;

/// `Ok` for the status `OK`, the reason the function wrote otherwise.
fn done(status: i32, reason: String) -> Result<(), String> {
    if status == OK { Ok(()) } else { Err(reason) }
}

/// A custom bridge behind its table. Every function of the table is present.
struct PluginBridge {
    kind: String,
    self_: *mut c_void,
    add: AddFn,
    remove: unsafe extern "C" fn(*mut c_void, *mut HyphaGatewayHost, u64) -> bool,
    cycle: unsafe extern "C" fn(*mut c_void, *mut HyphaGatewayHost),
    health: unsafe extern "C" fn(*mut c_void, *mut HyphaGatewayCheck),
    destroy: DestroyFn,
}

impl PluginBridge {
    fn new(kind: String, table: HyphaGatewayBridge) -> Option<Self> {
        Some(Self {
            kind,
            self_: table.self_,
            add: table.add?,
            remove: table.remove?,
            cycle: table.cycle?,
            health: table.health?,
            destroy: table.destroy?,
        })
    }
}

impl Drop for PluginBridge {
    fn drop(&mut self) {
        // SAFETY: the table's functions and `self_` are valid until `hypha_gateway_run`
        // returns, and destroy is called this once (`plugin.h`).
        unsafe { (self.destroy)(self.self_) };
    }
}

impl Bridge for PluginBridge {
    fn kind(&self) -> &str {
        &self.kind
    }

    fn add(
        &mut self,
        endpoints: &mut EndpointManager<'_>,
        route: &Route,
    ) -> Result<RouteId, Refused> {
        let mut reason = String::new();
        let mut id = 0_u64;
        // SAFETY: the table is valid (`plugin.h`); the handles point to values that live
        // through the call, and nothing else uses them meanwhile.
        let status = unsafe {
            (self.add)(
                self.self_,
                host_handle(endpoints),
                route_handle(route),
                &raw mut id,
                reason_handle(&mut reason),
            )
        };
        if status == OK {
            return RouteId::try_from(id)
                .map_err(|_| Refused::of_route(route, Cause::Backend, "the bridge gave no id"));
        }
        if reason.is_empty() {
            reason = format!("route `{}`: the bridge gave no reason", route.name);
        }
        Err(refusal_of(status, reason))
    }

    fn remove(&mut self, endpoints: &mut EndpointManager<'_>, id: RouteId) -> bool {
        let id = u64::try_from(id).unwrap_or(u64::MAX);
        // SAFETY: as in `add`.
        unsafe { (self.remove)(self.self_, host_handle(endpoints), id) }
    }

    fn cycle(&mut self, endpoints: &mut EndpointManager<'_>) {
        // SAFETY: as in `add`.
        unsafe { (self.cycle)(self.self_, host_handle(endpoints)) };
    }

    fn health(&mut self) -> Check {
        let mut check = Check::new("", Level::Error, "the bridge reported no health");
        // SAFETY: as in `add`; the handle points to `check`, which lives through the call.
        unsafe { (self.health)(self.self_, check_handle(&mut check)) };
        if check.name.is_empty() {
            check.name = format!("bridge/{}", self.kind);
        }
        check
    }
}

/// A TRDP stack behind its table.
struct PluginTrdp {
    self_: *mut c_void,
    open_sink: OpenPortFn,
    open_source: OpenPortFn,
    close: unsafe extern "C" fn(*mut c_void, u32),
    get: unsafe extern "C" fn(*mut c_void, u32, *mut u8, usize) -> HyphaGatewayPdReceive,
    put: unsafe extern "C" fn(*mut c_void, u32, *const u8, usize, *mut HyphaGatewayReason) -> i32,
    stop: unsafe extern "C" fn(*mut c_void, u32),
    process: unsafe extern "C" fn(*mut c_void),
    destroy: DestroyFn,
}

impl PluginTrdp {
    fn new(table: HyphaGatewayTrdpDriver) -> Option<Self> {
        Some(Self {
            self_: table.self_,
            open_sink: table.open_sink?,
            open_source: table.open_source?,
            close: table.close?,
            get: table.get?,
            put: table.put?,
            stop: table.stop?,
            process: table.process?,
            destroy: table.destroy?,
        })
    }

    fn open(&mut self, open: OpenPortFn, port: &PdPort) -> Result<(), String> {
        let table = HyphaGatewayPdPort {
            com_id: port.com_id,
            ip: HyphaGatewayText::of(&port.ip),
            period_ms: port.period_ms,
            dataset_size: port.dataset_size,
        };
        let mut reason = String::new();
        // SAFETY: the table is valid (`plugin.h`); `table` and `reason` live through the call.
        let status = unsafe { open(self.self_, &raw const table, reason_handle(&mut reason)) };
        done(status, reason)
    }
}

impl Drop for PluginTrdp {
    fn drop(&mut self) {
        // SAFETY: the table is valid until `hypha_gateway_run` returns; destroy is called once.
        unsafe { (self.destroy)(self.self_) };
    }
}

impl TrdpDriver for PluginTrdp {
    fn open_sink(&mut self, port: &PdPort) -> Result<(), String> {
        self.open(self.open_sink, port)
    }

    fn open_source(&mut self, port: &PdPort) -> Result<(), String> {
        self.open(self.open_source, port)
    }

    fn close(&mut self, com_id: u32) {
        // SAFETY: the table is valid (`plugin.h`).
        unsafe { (self.close)(self.self_, com_id) };
    }

    fn get(&mut self, com_id: u32, buffer: &mut [u8]) -> PdReceive {
        // SAFETY: the table is valid; `buffer` is writable for its length through the call.
        let received = unsafe { (self.get)(self.self_, com_id, buffer.as_mut_ptr(), buffer.len()) };
        let state = match received.state {
            0 => PdState::Fresh,
            1 => PdState::NoData,
            2 => PdState::TimedOut,
            // A state this interface does not name is a telegram the stack refused.
            _ => PdState::Corrupt,
        };
        PdReceive { state, size: received.size, sequence: received.sequence }
    }

    fn put(&mut self, com_id: u32, dataset: &[u8]) -> Result<(), String> {
        let mut reason = String::new();
        // SAFETY: the table is valid; `dataset` and `reason` live through the call.
        let status = unsafe {
            (self.put)(
                self.self_,
                com_id,
                dataset.as_ptr(),
                dataset.len(),
                reason_handle(&mut reason),
            )
        };
        done(status, reason)
    }

    fn stop(&mut self, com_id: u32) {
        // SAFETY: the table is valid (`plugin.h`).
        unsafe { (self.stop)(self.self_, com_id) };
    }

    fn process(&mut self) {
        // SAFETY: the table is valid (`plugin.h`).
        unsafe { (self.process)(self.self_) };
    }
}

/// A CANopen stack behind its table.
struct PluginCan {
    self_: *mut c_void,
    open: unsafe extern "C" fn(*mut c_void, u8, *mut HyphaGatewayReason) -> i32,
    close: unsafe extern "C" fn(*mut c_void, u8),
    read: unsafe extern "C" fn(
        *mut c_void,
        u8,
        u16,
        u8,
        *mut u8,
        usize,
        *mut HyphaGatewayReason,
    ) -> i32,
    write: CanWriteFn,
    state: unsafe extern "C" fn(*mut c_void) -> u8,
    destroy: DestroyFn,
}

impl PluginCan {
    fn new(table: HyphaGatewayCanDriver) -> Option<Self> {
        Some(Self {
            self_: table.self_,
            open: table.open?,
            close: table.close?,
            read: table.read?,
            write: table.write?,
            state: table.state?,
            destroy: table.destroy?,
        })
    }
}

impl Drop for PluginCan {
    fn drop(&mut self) {
        // SAFETY: the table is valid until `hypha_gateway_run` returns; destroy is called once.
        unsafe { (self.destroy)(self.self_) };
    }
}

impl CanOdDriver for PluginCan {
    fn open(&mut self, node_id: u8) -> Result<(), String> {
        let mut reason = String::new();
        // SAFETY: the table is valid; `reason` lives through the call.
        let status = unsafe { (self.open)(self.self_, node_id, reason_handle(&mut reason)) };
        done(status, reason)
    }

    fn close(&mut self, node_id: u8) {
        // SAFETY: the table is valid (`plugin.h`).
        unsafe { (self.close)(self.self_, node_id) };
    }

    fn read(
        &mut self,
        node_id: u8,
        index: u16,
        subindex: u8,
        value: &mut [u8],
    ) -> Result<(), String> {
        let mut reason = String::new();
        // SAFETY: the table is valid; `value` is writable for its length, and `reason`
        // lives through the call.
        let status = unsafe {
            (self.read)(
                self.self_,
                node_id,
                index,
                subindex,
                value.as_mut_ptr(),
                value.len(),
                reason_handle(&mut reason),
            )
        };
        done(status, reason)
    }

    fn write(&mut self, node_id: u8, index: u16, subindex: u8, value: &[u8]) -> Result<(), String> {
        let mut reason = String::new();
        // SAFETY: the table is valid; `value` and `reason` live through the call.
        let status = unsafe {
            (self.write)(
                self.self_,
                node_id,
                index,
                subindex,
                value.as_ptr(),
                value.len(),
                reason_handle(&mut reason),
            )
        };
        done(status, reason)
    }

    fn state(&mut self) -> BusState {
        // SAFETY: the table is valid (`plugin.h`).
        let state = unsafe { (self.state)(self.self_) };
        // A state this interface does not name is not trusted.
        if state == 0 { BusState::Operational } else { BusState::Fault }
    }
}

/// Call a create function of `context` and read the table it filled.
///
/// # Safety
/// `create` and `context` are those of one valid `HyphaGatewayBridgeFactory`, and `empty`
/// is a table of the type `create` fills.
unsafe fn create<Table: Copy>(
    stack: &str,
    create: Option<CreateFn<Table>>,
    context: *mut c_void,
    mut empty: Table,
) -> Result<Table, Refused> {
    let Some(create) = create else {
        return Err(Refused::new(Cause::Config, format!("{stack} factory is empty")));
    };
    let mut reason = String::new();
    // SAFETY: `create` and `context` are valid (`# Safety`); `empty` and `reason` live
    // through the call.
    let status = unsafe { create(context, &raw mut empty, reason_handle(&mut reason)) };
    if status == OK {
        return Ok(empty);
    }
    let cause = if status == super::CONFIG { Cause::Config } else { Cause::Backend };
    Err(Refused::new(cause, format!("{stack}: {reason}")))
}

/// The gateway's factory of the bridge that `table` describes. The table's functions and
/// contexts must stay valid while the factory or a bridge of it lives (`plugin.h`).
#[must_use]
pub fn factory(table: HyphaGatewayBridgeFactory) -> BridgeFactory {
    Box::new(move || {
        if table.revision != PLUGIN_REVISION {
            let reason = format!(
                "a bridge was built for plugin revision {}, the gateway has {PLUGIN_REVISION}",
                table.revision
            );
            return Err(Refused::new(Cause::Config, reason));
        }
        let incomplete =
            |stack: &str| Refused::new(Cause::Config, format!("{stack} table has a null function"));
        match table.kind_of_bridge {
            BRIDGE_UDP => Ok(Box::new(UdpBridge::new()) as Box<dyn Bridge>),
            BRIDGE_TRDP => {
                let empty = HyphaGatewayTrdpDriver {
                    self_: std::ptr::null_mut(),
                    open_sink: None,
                    open_source: None,
                    close: None,
                    get: None,
                    put: None,
                    stop: None,
                    process: None,
                    destroy: None,
                };
                // SAFETY: the factory table is valid until `hypha_gateway_run` returns.
                let filled =
                    unsafe { create("TRDP driver", table.create_trdp, table.context, empty) }?;
                let driver = PluginTrdp::new(filled).ok_or_else(|| incomplete("TRDP driver"))?;
                Ok(Box::new(TrdpBridge::new(Box::new(driver))))
            }
            BRIDGE_CANOPEN => {
                let empty = HyphaGatewayCanDriver {
                    self_: std::ptr::null_mut(),
                    open: None,
                    close: None,
                    read: None,
                    write: None,
                    state: None,
                    destroy: None,
                };
                // SAFETY: the factory table is valid until `hypha_gateway_run` returns.
                let filled = unsafe {
                    create("CANopen driver", table.create_canopen, table.context, empty)
                }?;
                let driver = PluginCan::new(filled).ok_or_else(|| incomplete("CANopen driver"))?;
                Ok(Box::new(CanBridge::new(Box::new(driver))))
            }
            BRIDGE_CUSTOM => {
                let empty = HyphaGatewayBridge {
                    self_: std::ptr::null_mut(),
                    add: None,
                    remove: None,
                    cycle: None,
                    health: None,
                    destroy: None,
                };
                // SAFETY: the factory table is valid until `hypha_gateway_run` returns, and
                // its kind is `kind.size` readable bytes or null.
                let kind = unsafe { text(table.kind.data, table.kind.size) };
                // SAFETY: as above.
                let filled =
                    unsafe { create("bridge", table.create_bridge, table.context, empty) }?;
                let bridge = PluginBridge::new(kind, filled).ok_or_else(|| incomplete("bridge"))?;
                Ok(Box::new(bridge))
            }
            other => Err(Refused::new(Cause::Config, format!("bridge type {other} is unknown"))),
        }
    })
}

//! The C boundary of the plugin interface (`plugin.h`): what a table with a fault is
//! refused with, what a null argument returns, and a custom bridge and the driver tables
//! wired to the gateway on a live bus. The test plays the adapter's side in Rust.

#![expect(unsafe_code, reason = "the test plays the adapter's side of the C boundary")]

mod common;

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};

use common::{DATASET, FIELDS, LIMIT, MESSAGE, door_publisher, door_subscriber, join, topic};
use hypha_fieldbus::Route;
use hypha_gateway::bridge::Bridge;
use hypha_gateway::endpoints::{EndpointManager, RouteId};
use hypha_gateway::health::Level;
use hypha_gateway::plugin::host::{
    HyphaGatewayCheck, HyphaGatewayHost, HyphaGatewayReason, HyphaGatewayRoute,
    hypha_gateway_check_set, hypha_gateway_endpoint_close, hypha_gateway_endpoint_open,
    hypha_gateway_endpoint_output, hypha_gateway_endpoint_publish, hypha_gateway_params_finish,
    hypha_gateway_params_int, hypha_gateway_params_open, hypha_gateway_reason_set,
    hypha_gateway_route_info,
};
use hypha_gateway::plugin::tables::{
    BRIDGE_CANOPEN, BRIDGE_CUSTOM, BRIDGE_TRDP, BRIDGE_UDP, HyphaGatewayBridge,
    HyphaGatewayBridgeFactory, HyphaGatewayCanDriver, HyphaGatewayPdPort, HyphaGatewayPdReceive,
    HyphaGatewayTrdpDriver, factory,
};
use hypha_gateway::plugin::{
    BACKEND, CONFIG, HyphaGatewayText, INVALID_ARGUMENT, OK, PLUGIN_REVISION, hypha_gateway_run,
};
use hypha_gateway::{Cause, Refused};
use hypha_testkit::wait_until;

/// The demo bridges and the driver tables destroyed so far. One test uses each counter.
static DEMO_DESTROYED: AtomicU32 = AtomicU32::new(0);
static DRIVERS_DESTROYED: AtomicU32 = AtomicU32::new(0);

const fn text(of: &'static str) -> HyphaGatewayText {
    HyphaGatewayText { data: of.as_ptr().cast(), size: of.len() }
}

/// Write `said` as the reason and return `status`.
fn refuse(reason: *mut HyphaGatewayReason, status: i32, said: &str) -> i32 {
    // SAFETY: `reason` is the handle the gateway gave, and `said` is readable.
    unsafe { hypha_gateway_reason_set(reason, said.as_ptr().cast(), said.len()) };
    status
}

/// The demo bridge's own state: the route it holds.
#[derive(Default)]
struct Demo {
    id: Option<u64>,
}

unsafe extern "C" fn demo_add(
    this: *mut c_void,
    host: *mut HyphaGatewayHost,
    route: *const HyphaGatewayRoute,
    id: *mut u64,
    reason: *mut HyphaGatewayReason,
) -> i32 {
    let (kind, key) = ("demo", "channel");
    // SAFETY: `route` is the handle of this call; `kind` is readable.
    let params = unsafe { hypha_gateway_params_open(route, kind.as_ptr().cast(), kind.len()) };
    let mut channel = 0_i64;
    // SAFETY: `params` is the open reader; `key` is readable and `channel` writable.
    _ = unsafe {
        hypha_gateway_params_int(
            params,
            key.as_ptr().cast(),
            key.len(),
            0,
            255,
            true,
            &raw mut channel,
        )
    };
    // SAFETY: `params` is finished this once; `reason` is the handle of this call.
    let read = unsafe { hypha_gateway_params_finish(params, reason) };
    if read != OK {
        return read;
    }
    // SAFETY: the handles are those of this call, and `id` is writable.
    let opened = unsafe { hypha_gateway_endpoint_open(host, route, id, reason) };
    if opened == OK {
        // SAFETY: `this` is the `Demo` that `create_demo` boxed, used by this call alone.
        let demo = unsafe { &mut *this.cast::<Demo>() };
        // SAFETY: the gateway's `id` is readable, and the open wrote it.
        demo.id = Some(unsafe { id.read() });
    }
    opened
}

unsafe extern "C" fn demo_remove(this: *mut c_void, host: *mut HyphaGatewayHost, id: u64) -> bool {
    // SAFETY: `this` is the `Demo` that `create_demo` boxed, used by this call alone.
    let demo = unsafe { &mut *this.cast::<Demo>() };
    demo.id = None;
    // SAFETY: `host` is the handle of this call.
    unsafe { hypha_gateway_endpoint_close(host, id) }
}

unsafe extern "C" fn demo_cycle(this: *mut c_void, host: *mut HyphaGatewayHost) {
    // SAFETY: `this` is the `Demo` that `create_demo` boxed, used by this call alone.
    let demo = unsafe { &*this.cast::<Demo>() };
    if let Some(id) = demo.id {
        // SAFETY: `host` is the handle of this call; the dataset is readable.
        _ = unsafe { hypha_gateway_endpoint_publish(host, id, DATASET.as_ptr(), DATASET.len()) };
    }
}

unsafe extern "C" fn demo_health(_this: *mut c_void, check: *mut HyphaGatewayCheck) {
    let said = "one frame a cycle";
    // SAFETY: `check` is the handle of this call; the texts are readable or null.
    unsafe { hypha_gateway_check_set(check, 1, null(), 0, said.as_ptr().cast(), said.len()) };
}

unsafe extern "C" fn demo_destroy(this: *mut c_void) {
    // SAFETY: `this` came from `Box::into_raw` in `create_demo` and is destroyed once.
    drop(unsafe { Box::from_raw(this.cast::<Demo>()) });
    DEMO_DESTROYED.fetch_add(1, Ordering::Relaxed);
}

fn demo_table() -> HyphaGatewayBridge {
    HyphaGatewayBridge {
        self_: Box::into_raw(Box::new(Demo::default())).cast(),
        add: Some(demo_add),
        remove: Some(demo_remove),
        cycle: Some(demo_cycle),
        health: Some(demo_health),
        destroy: Some(demo_destroy),
    }
}

unsafe extern "C" fn create_demo(
    _context: *mut c_void,
    bridge: *mut HyphaGatewayBridge,
    _reason: *mut HyphaGatewayReason,
) -> i32 {
    // SAFETY: the gateway's `bridge` is a writable table.
    unsafe { bridge.write(demo_table()) };
    OK
}

/// A table that lacks `cycle`. It owns nothing, so nothing leaks when it is refused.
unsafe extern "C" fn create_incomplete(
    _context: *mut c_void,
    bridge: *mut HyphaGatewayBridge,
    _reason: *mut HyphaGatewayReason,
) -> i32 {
    let table = HyphaGatewayBridge {
        self_: null_mut(),
        add: Some(demo_add),
        remove: Some(demo_remove),
        cycle: None,
        health: Some(demo_health),
        destroy: Some(demo_destroy),
    };
    // SAFETY: the gateway's `bridge` is a writable table.
    unsafe { bridge.write(table) };
    OK
}

unsafe extern "C" fn create_unlicensed(
    _context: *mut c_void,
    _bridge: *mut HyphaGatewayBridge,
    reason: *mut HyphaGatewayReason,
) -> i32 {
    refuse(reason, CONFIG, "no licence")
}

unsafe extern "C" fn create_broken(
    _context: *mut c_void,
    _bridge: *mut HyphaGatewayBridge,
    reason: *mut HyphaGatewayReason,
) -> i32 {
    refuse(reason, BACKEND, "no device")
}

fn table(kind_of_bridge: u32) -> HyphaGatewayBridgeFactory {
    HyphaGatewayBridgeFactory {
        revision: PLUGIN_REVISION,
        kind_of_bridge,
        kind: text("demo"),
        context: null_mut(),
        create_bridge: None,
        create_trdp: None,
        create_canopen: None,
    }
}

fn refusal(made: Result<Box<dyn Bridge>, Refused>) -> Result<Refused, String> {
    match made {
        Ok(bridge) => Err(format!("a bridge of kind `{}` was made", bridge.kind())),
        Err(refused) => Ok(refused),
    }
}

#[test]
fn a_table_with_a_fault_is_refused_with_its_cause() -> Result<(), String> {
    let custom =
        |create| HyphaGatewayBridgeFactory { create_bridge: create, ..table(BRIDGE_CUSTOM) };
    let cases = [
        (
            HyphaGatewayBridgeFactory { revision: 2, ..table(BRIDGE_UDP) },
            Cause::Config,
            "revision 2",
        ),
        (table(9), Cause::Config, "bridge type 9 is unknown"),
        (custom(None), Cause::Config, "factory is empty"),
        (table(BRIDGE_TRDP), Cause::Config, "TRDP driver factory is empty"),
        (table(BRIDGE_CANOPEN), Cause::Config, "CANopen driver factory is empty"),
        (custom(Some(create_incomplete)), Cause::Config, "null function"),
        (custom(Some(create_unlicensed)), Cause::Config, "no licence"),
        (custom(Some(create_broken)), Cause::Backend, "no device"),
    ];
    for (faulty, cause, said) in cases {
        let refused = refusal(factory(faulty)())?;
        assert_eq!(refused.cause, cause, "{refused}");
        assert!(refused.reason.contains(said), "{refused}");
    }
    let udp = factory(table(BRIDGE_UDP))().map_err(|refused| refused.to_string())?;
    assert_eq!(udp.kind(), "udp");
    Ok(())
}

#[test]
fn a_null_argument_is_refused_and_never_read() {
    let mut id = 0_u64;
    // SAFETY: every pointer is null or points to a live value of this test.
    unsafe {
        hypha_gateway_reason_set(null_mut(), null(), 0);
    }
    // SAFETY: as above.
    let opened =
        unsafe { hypha_gateway_endpoint_open(null_mut(), null(), &raw mut id, null_mut()) };
    assert_eq!(opened, INVALID_ARGUMENT);
    // SAFETY: as above.
    assert!(!unsafe { hypha_gateway_route_info(null(), null_mut()) });
    // SAFETY: as above.
    assert!(unsafe { hypha_gateway_params_open(null(), null(), 0) }.is_null());
    // SAFETY: as above.
    assert_eq!(unsafe { hypha_gateway_params_finish(null_mut(), null_mut()) }, INVALID_ARGUMENT);
    // SAFETY: as above.
    let published = unsafe { hypha_gateway_endpoint_publish(null_mut(), 0, null(), 0) };
    assert_eq!(published, INVALID_ARGUMENT);
    // SAFETY: as above.
    let output = unsafe { hypha_gateway_endpoint_output(null_mut(), 0, null_mut(), null_mut()) };
    assert_eq!(output, INVALID_ARGUMENT);
    // SAFETY: as above.
    assert!(!unsafe { hypha_gateway_endpoint_close(null_mut(), 0) });
    // SAFETY: no argument and no table: the usage error, before anything is read.
    assert_eq!(unsafe { hypha_gateway_run(0, null(), null(), null(), 0) }, 2);
}

/// Add `route` once its schema is on the bus: the first outcome that is not "not ready".
fn add_when_ready(
    bridge: &mut dyn Bridge,
    endpoints: &mut EndpointManager<'_>,
    route: &Route,
) -> Result<RouteId, Refused> {
    let mut outcome = Err(Refused::new(Cause::NotReady, "never asked"));
    wait_until(LIMIT, || {
        outcome = bridge.add(endpoints, route);
        !matches!(&outcome, Err(refused) if refused.cause == Cause::NotReady)
    });
    outcome
}

#[test]
fn a_custom_bridge_table_reads_its_parameters_and_publishes_onto_the_bus() -> Result<(), String> {
    let in_topic = topic("plugin_in");
    let manifest = common::manifest(&format!(
        "{}{}",
        common::route("in", "in", &in_topic, "kind = \"demo\", channel = 1", FIELDS),
        common::route("typo", "in", &in_topic, "kind = \"demo\", channel = 1, typo = 1", FIELDS),
    ))?;
    let [incoming, typo] = manifest.routes.as_slice() else {
        return Err("two routes".to_owned());
    };
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &in_topic)?;
    let mut subscriber = door_subscriber(&peer, &in_topic)?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway, &manifest);
    let destroyed = DEMO_DESTROYED.load(Ordering::Relaxed);
    let make = factory(HyphaGatewayBridgeFactory {
        create_bridge: Some(create_demo),
        ..table(BRIDGE_CUSTOM)
    });
    let mut bridge = make().map_err(|refused| refused.to_string())?;
    assert_eq!(bridge.kind(), "demo");

    let refused = bridge.add(&mut endpoints, typo).expect_err("a key the bridge does not read");
    assert_eq!(refused.cause, Cause::Config, "{refused}");
    assert!(refused.reason.contains("typo"), "{refused}");
    assert_eq!(endpoints.size(), 0, "the refused route left no endpoint");

    let id = add_when_ready(bridge.as_mut(), &mut endpoints, incoming)
        .map_err(|refused| refused.to_string())?;
    let mut seen = None;
    assert!(wait_until(LIMIT, || {
        bridge.cycle(&mut endpoints);
        seen = common::next_message(&mut subscriber);
        seen.is_some()
    }));
    assert_eq!(seen.ok_or("a message")?, MESSAGE);
    assert!(endpoints.counters(id).forwarded >= 1);
    let health = bridge.health();
    assert_eq!(
        (health.name.as_str(), health.level, health.message.as_str()),
        ("bridge/demo", Level::Warn, "one frame a cycle")
    );

    assert!(bridge.remove(&mut endpoints, id));
    assert_eq!(endpoints.size(), 0);
    drop(bridge);
    assert_eq!(DEMO_DESTROYED.load(Ordering::Relaxed).wrapping_sub(destroyed), 1, "destroyed once");
    Ok(())
}

unsafe extern "C" fn trdp_open(
    _this: *mut c_void,
    port: *const HyphaGatewayPdPort,
    reason: *mut HyphaGatewayReason,
) -> i32 {
    // SAFETY: the gateway's `port` is readable for this call.
    let com_id = unsafe { &*port }.com_id;
    refuse(reason, BACKEND, &format!("no link for ComId {com_id}"))
}

unsafe extern "C" fn trdp_get(
    _this: *mut c_void,
    _com_id: u32,
    _buffer: *mut u8,
    _size: usize,
) -> HyphaGatewayPdReceive {
    HyphaGatewayPdReceive { state: 1, size: 0, sequence: 0 }
}

unsafe extern "C" fn trdp_put(
    _this: *mut c_void,
    _com_id: u32,
    _dataset: *const u8,
    _size: usize,
    _reason: *mut HyphaGatewayReason,
) -> i32 {
    OK
}

unsafe extern "C" fn of_com_id(_this: *mut c_void, _com_id: u32) {}

unsafe extern "C" fn trdp_process(_this: *mut c_void) {}

unsafe extern "C" fn count_destroyed(_this: *mut c_void) {
    DRIVERS_DESTROYED.fetch_add(1, Ordering::Relaxed);
}

unsafe extern "C" fn create_trdp(
    _context: *mut c_void,
    driver: *mut HyphaGatewayTrdpDriver,
    _reason: *mut HyphaGatewayReason,
) -> i32 {
    let table = HyphaGatewayTrdpDriver {
        self_: null_mut(),
        open_sink: Some(trdp_open),
        open_source: Some(trdp_open),
        close: Some(of_com_id),
        get: Some(trdp_get),
        put: Some(trdp_put),
        stop: Some(of_com_id),
        process: Some(trdp_process),
        destroy: Some(count_destroyed),
    };
    // SAFETY: the gateway's `driver` is a writable table.
    unsafe { driver.write(table) };
    OK
}

unsafe extern "C" fn can_open(
    _this: *mut c_void,
    node_id: u8,
    reason: *mut HyphaGatewayReason,
) -> i32 {
    refuse(reason, BACKEND, &format!("node {node_id} does not answer"))
}

unsafe extern "C" fn can_close(_this: *mut c_void, _node_id: u8) {}

unsafe extern "C" fn can_read(
    _this: *mut c_void,
    _node_id: u8,
    _index: u16,
    _subindex: u8,
    _value: *mut u8,
    _size: usize,
    _reason: *mut HyphaGatewayReason,
) -> i32 {
    OK
}

unsafe extern "C" fn can_write(
    _this: *mut c_void,
    _node_id: u8,
    _index: u16,
    _subindex: u8,
    _value: *const u8,
    _size: usize,
    _reason: *mut HyphaGatewayReason,
) -> i32 {
    OK
}

unsafe extern "C" fn can_state(_this: *mut c_void) -> u8 {
    0
}

unsafe extern "C" fn create_canopen(
    _context: *mut c_void,
    driver: *mut HyphaGatewayCanDriver,
    _reason: *mut HyphaGatewayReason,
) -> i32 {
    let table = HyphaGatewayCanDriver {
        self_: null_mut(),
        open: Some(can_open),
        close: Some(can_close),
        read: Some(can_read),
        write: Some(can_write),
        state: Some(can_state),
        destroy: Some(count_destroyed),
    };
    // SAFETY: the gateway's `driver` is a writable table.
    unsafe { driver.write(table) };
    OK
}

#[test]
fn a_driver_table_reaches_its_built_in_bridge_and_its_reason_comes_back() -> Result<(), String> {
    let in_topic = topic("plugin_drivers");
    let can_layout = "endianness = \"le\"\n\
        [[routes.fields]]\nmsg = \"door_id\"\naddress = \"0x2000:01\"\ntype = \"u16\"\n";
    let manifest = common::manifest(&format!(
        "{}{}",
        common::route(
            "sink",
            "in",
            &in_topic,
            "kind = \"trdp\", com_id = 1001, ip = \"239.1.1.1\", period_ms = 100",
            FIELDS
        ),
        common::route("status", "in", &in_topic, "kind = \"canopen\", node_id = 5", can_layout),
    ))?;
    let [sink, status] = manifest.routes.as_slice() else {
        return Err("two routes".to_owned());
    };
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &in_topic)?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway, &manifest);
    let destroyed = DRIVERS_DESTROYED.load(Ordering::Relaxed);
    let cases = [
        (
            HyphaGatewayBridgeFactory { create_trdp: Some(create_trdp), ..table(BRIDGE_TRDP) },
            "trdp",
            sink,
            "no link for ComId 1001",
        ),
        (
            HyphaGatewayBridgeFactory {
                create_canopen: Some(create_canopen),
                ..table(BRIDGE_CANOPEN)
            },
            "canopen",
            status,
            "node 5 does not answer",
        ),
    ];
    for (driver, kind, route, said) in cases {
        let mut bridge = factory(driver)().map_err(|refused| refused.to_string())?;
        assert_eq!(bridge.kind(), kind);
        let refused = add_when_ready(bridge.as_mut(), &mut endpoints, route)
            .expect_err("the driver refuses to open");
        assert!(refused.reason.contains(said), "{refused}");
        assert_eq!(endpoints.size(), 0, "the refused route left no endpoint");
    }
    assert_eq!(
        DRIVERS_DESTROYED.load(Ordering::Relaxed).wrapping_sub(destroyed),
        2,
        "each destroyed once"
    );
    Ok(())
}

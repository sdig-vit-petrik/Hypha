//! The built-in bridges on a live bus: each binds its routes, carries a dataset both ways
//! and reports its health. The drivers of TRDP and CANopen are fakes of the test.

mod common;

use std::cell::RefCell;
use std::net::{Ipv4Addr, UdpSocket};
use std::rc::Rc;

use common::{DATASET, FIELDS, LIMIT, MESSAGE, door_publisher, door_subscriber, join, topic};
use hypha_gateway::Cause;
use hypha_gateway::bridge::{Bridge, Pending, bind_pending, collect_health};
use hypha_gateway::can::{BusState, CanBridge, CanOdDriver};
use hypha_gateway::endpoints::EndpointManager;
use hypha_gateway::health::Level;
use hypha_gateway::trdp::{PdPort, PdReceive, PdState, TrdpBridge, TrdpDriver};
use hypha_gateway::udp::UdpBridge;
use hypha_testkit::wait_until;

/// A free local UDP port: bound once, then released for the bridge.
fn free_port() -> Result<u16, String> {
    let socket = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|error| error.to_string())?;
    socket.local_addr().map(|address| address.port()).map_err(|error| error.to_string())
}

#[test]
fn the_udp_bridge_carries_datagrams_both_ways_and_refuses_a_shared_length() -> Result<(), String> {
    let (in_topic, out_topic) = (topic("udp_in"), topic("udp_out"));
    let receiver = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|error| error.to_string())?;
    receiver.set_nonblocking(true).map_err(|error| error.to_string())?;
    let out_port = receiver.local_addr().map_err(|error| error.to_string())?.port();
    let in_port = free_port()?;
    let udp = |port: u16| format!("kind = \"udp\", ip = \"127.0.0.1\", port = {port}");
    let manifest = common::manifest(&format!(
        "{}{}{}",
        common::route("in", "in", &in_topic, &udp(in_port), FIELDS),
        common::route("out", "out", &out_topic, &udp(out_port), FIELDS),
        common::route("twin", "in", &in_topic, &udp(in_port), FIELDS),
    ))?;
    let [incoming, outgoing, twin] = manifest.routes.as_slice() else {
        return Err("three routes".to_owned());
    };
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &in_topic)?;
    let mut subscriber = door_subscriber(&peer, &in_topic)?;
    let mut publisher = door_publisher(&peer, &out_topic)?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway);
    let mut bridges: Vec<Box<dyn Bridge>> = vec![Box::new(UdpBridge::new())];
    let mut pending =
        vec![Pending { bridge: 0, route: incoming }, Pending { bridge: 0, route: outgoing }];
    assert!(wait_until(LIMIT, || {
        bind_pending(&mut bridges, &mut endpoints, &mut pending).is_ok() && pending.is_empty()
    }));
    let bridge = bridges.first_mut().ok_or("one bridge")?;

    let twin_refused = bridge.add(&mut endpoints, twin).expect_err("one length fits both");
    assert_eq!(twin_refused.cause, Cause::Config, "{twin_refused}");
    assert!(twin_refused.reason.contains("with route `in`"), "{twin_refused}");
    assert_eq!(endpoints.size(), 2, "the refused route left no endpoint");

    let sender = UdpSocket::bind((Ipv4Addr::LOCALHOST, 0)).map_err(|error| error.to_string())?;
    let target = (Ipv4Addr::LOCALHOST, in_port);
    sender.send_to(&DATASET[..7], target).map_err(|error| error.to_string())?;
    let mut seen = None;
    assert!(wait_until(LIMIT, || {
        let sent = sender.send_to(&DATASET, target).is_ok();
        bridge.cycle(&mut endpoints);
        seen = common::next_message(&mut subscriber);
        sent && seen.is_some()
    }));
    assert_eq!(seen.ok_or("a message")?, MESSAGE);
    assert!(endpoints.counters(0).refused >= 1, "a datagram of no route's length");

    let mut datagram = [0_u8; 64];
    let mut length = None;
    assert!(wait_until(LIMIT, || {
        let sent = publisher.publish(&MESSAGE);
        bridge.cycle(&mut endpoints);
        length = receiver.recv(&mut datagram).ok();
        sent && length.is_some()
    }));
    assert_eq!(datagram.get(..length.ok_or("a datagram")?), Some(DATASET.as_slice()));
    assert!(endpoints.counters(1).forwarded >= 1);
    let health = bridge.health();
    assert_eq!((health.name.as_str(), health.level), ("bridge/udp", Level::Ok), "{health:?}");
    Ok(())
}

/// What the fake TRDP stack saw and what it gives.
#[derive(Default)]
struct TrdpStack {
    opened: Vec<PdPort>,
    closed: Vec<u32>,
    telegram: Option<(PdState, u32, Vec<u8>)>,
    put: Vec<Vec<u8>>,
    put_error: Option<String>,
}

struct FakeTrdp(Rc<RefCell<TrdpStack>>);

impl TrdpDriver for FakeTrdp {
    fn open_sink(&mut self, port: &PdPort) -> Result<(), String> {
        self.0.borrow_mut().opened.push(port.clone());
        Ok(())
    }

    fn open_source(&mut self, port: &PdPort) -> Result<(), String> {
        self.open_sink(port)
    }

    fn close(&mut self, com_id: u32) {
        self.0.borrow_mut().closed.push(com_id);
    }

    fn get(&mut self, _com_id: u32, buffer: &mut [u8]) -> PdReceive {
        let stack = self.0.borrow();
        let Some((state, sequence, bytes)) = &stack.telegram else {
            return PdReceive::default();
        };
        for (target, byte) in buffer.iter_mut().zip(bytes) {
            *target = *byte;
        }
        PdReceive { state: *state, size: bytes.len(), sequence: *sequence }
    }

    fn put(&mut self, _com_id: u32, dataset: &[u8]) -> Result<(), String> {
        let mut stack = self.0.borrow_mut();
        if let Some(reason) = stack.put_error.clone() {
            return Err(reason);
        }
        stack.put.push(dataset.to_vec());
        Ok(())
    }

    fn stop(&mut self, _com_id: u32) {}

    fn process(&mut self) {}
}

#[test]
fn the_trdp_bridge_publishes_each_telegram_once_and_puts_a_fresh_dataset() -> Result<(), String> {
    let (in_topic, out_topic) = (topic("trdp_in"), topic("trdp_out"));
    let trdp = |com_id: u32| {
        format!("kind = \"trdp\", com_id = {com_id}, ip = \"239.1.1.1\", period_ms = 100")
    };
    let manifest = common::manifest(&format!(
        "{}{}{}",
        common::route("sink", "in", &in_topic, &trdp(1001), FIELDS),
        common::route("source", "out", &out_topic, &trdp(1002), FIELDS),
        common::route("twin", "out", &out_topic, &trdp(1002), FIELDS),
    ))?;
    let [sink, source, twin] = manifest.routes.as_slice() else {
        return Err("three routes".to_owned());
    };
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &in_topic)?;
    let mut subscriber = door_subscriber(&peer, &in_topic)?;
    let mut publisher = door_publisher(&peer, &out_topic)?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway);
    let stack = Rc::new(RefCell::new(TrdpStack::default()));
    let mut bridge = TrdpBridge::new(Box::new(FakeTrdp(Rc::clone(&stack))));
    assert!(wait_until(LIMIT, || bridge.add(&mut endpoints, sink).is_ok()));
    assert!(wait_until(LIMIT, || bridge.add(&mut endpoints, source).is_ok()));
    assert_eq!(stack.borrow().opened.len(), 2);
    assert_eq!(stack.borrow().opened.first().map(|port| port.dataset_size), Some(8));
    let twin_refused = bridge.add(&mut endpoints, twin).expect_err("the ComId is open");
    assert_eq!(twin_refused.cause, Cause::Config, "{twin_refused}");
    assert_eq!(bridge.health().level, Level::Warn, "the sink awaits data");

    // The sequence is new until the subscriber is admitted and one telegram arrives.
    let mut sequence = 0_u32;
    let mut seen = None;
    assert!(wait_until(LIMIT, || {
        sequence += 1;
        stack.borrow_mut().telegram = Some((PdState::Fresh, sequence, DATASET.to_vec()));
        bridge.cycle(&mut endpoints);
        seen = common::next_message(&mut subscriber);
        seen.is_some()
    }));
    assert_eq!(seen.ok_or("a message")?, MESSAGE);
    let forwarded = endpoints.counters(0).forwarded;
    bridge.cycle(&mut endpoints);
    assert_eq!(endpoints.counters(0).forwarded, forwarded, "one telegram is published once");
    stack.borrow_mut().telegram = Some((PdState::Fresh, sequence + 1, vec![0; 9]));
    bridge.cycle(&mut endpoints);
    assert_eq!(endpoints.counters(0).refused, 1, "a telegram longer than the dataset");
    stack.borrow_mut().telegram = Some((PdState::TimedOut, 0, Vec::new()));
    bridge.cycle(&mut endpoints);
    assert_eq!(endpoints.counters(0).stale, 1);
    assert_eq!(bridge.health().level, Level::Stale);

    assert!(wait_until(LIMIT, || {
        let sent = publisher.publish(&MESSAGE);
        bridge.cycle(&mut endpoints);
        sent && !stack.borrow().put.is_empty()
    }));
    assert_eq!(stack.borrow().put.first().map(Vec::as_slice), Some(DATASET.as_slice()));
    stack.borrow_mut().telegram = None;
    stack.borrow_mut().put_error = Some("link down".to_owned());
    bridge.cycle(&mut endpoints);
    let health = bridge.health();
    assert_eq!(health.level, Level::Error, "{health:?}");
    assert!(health.message.contains("link down"), "{health:?}");

    drop(bridge);
    assert_eq!(stack.borrow().closed, [1001, 1002]);
    Ok(())
}

/// A key that a bridge cannot serve refuses the route: a checksum would reach no CANopen peer,
/// and neither bus carries more than the dataset. No route opens a node, a port or an endpoint.
#[test]
fn a_bridge_refuses_the_keys_its_bus_cannot_serve() -> Result<(), String> {
    let integrity =
        "[routes.integrity]\nkind = \"fcs32\"\ncrc_offset = 4\ncoverage = \"before_crc\"\n";
    let entry = "[[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\naddress = \"0x2100:01\"\n";
    let can = "kind = \"canopen\", node_id = 5";
    let trdp = "kind = \"trdp\", com_id = 1001, ip = \"239.1.1.1\", period_ms = 100";
    let rows = [
        (can, format!("endianness = \"le\"\ndataset_size = 8\n{integrity}{entry}"), "integrity"),
        (can, format!("endianness = \"le\"\ndataset_size = 8\nmin_len = 8\n{entry}"), "min_len"),
        (trdp, format!("min_len = 8\n{FIELDS}"), "min_len"),
    ];
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway);
    let can_stack = Rc::new(RefCell::new(CanStack::default()));
    let trdp_stack = Rc::new(RefCell::new(TrdpStack::default()));
    let mut can_bridge = CanBridge::new(Box::new(FakeCan(Rc::clone(&can_stack))));
    let mut trdp_bridge = TrdpBridge::new(Box::new(FakeTrdp(Rc::clone(&trdp_stack))));
    for (endpoint, layout, key) in rows {
        let text = common::route("refused", "in", &topic("refused"), endpoint, &layout);
        let manifest = common::manifest(&text)?;
        let route = manifest.routes.first().ok_or("no route")?;
        let bridge: &mut dyn Bridge =
            if endpoint == can { &mut can_bridge } else { &mut trdp_bridge };
        let refused = bridge.add(&mut endpoints, route).expect_err(key);
        assert_eq!(refused.cause, Cause::Config, "{refused}");
        assert!(refused.reason.contains(key), "{refused}");
    }
    assert!(can_stack.borrow().opened.is_empty() && trdp_stack.borrow().opened.is_empty());
    assert_eq!(endpoints.size(), 0);
    Ok(())
}

/// The fake CANopen stack: the entries by index and subindex, and what it saw.
#[derive(Default)]
struct CanStack {
    entries: Vec<((u16, u8), Vec<u8>)>,
    written: Vec<((u16, u8), Vec<u8>)>,
    opened: Vec<u8>,
    closed: Vec<u8>,
    fault: bool,
}

struct FakeCan(Rc<RefCell<CanStack>>);

impl CanOdDriver for FakeCan {
    fn open(&mut self, node_id: u8) -> Result<(), String> {
        self.0.borrow_mut().opened.push(node_id);
        Ok(())
    }

    fn close(&mut self, node_id: u8) {
        self.0.borrow_mut().closed.push(node_id);
    }

    fn read(
        &mut self,
        _node: u8,
        index: u16,
        subindex: u8,
        value: &mut [u8],
    ) -> Result<(), String> {
        let stack = self.0.borrow();
        let entry = stack.entries.iter().find(|(address, _)| *address == (index, subindex));
        let (_, bytes) = entry.ok_or_else(|| format!("no entry {index:#06x}:{subindex:02x}"))?;
        value.copy_from_slice(bytes);
        Ok(())
    }

    fn write(&mut self, _node: u8, index: u16, subindex: u8, value: &[u8]) -> Result<(), String> {
        self.0.borrow_mut().written.push(((index, subindex), value.to_vec()));
        Ok(())
    }

    fn state(&mut self) -> BusState {
        if self.0.borrow().fault { BusState::Fault } else { BusState::Operational }
    }
}

#[test]
fn the_canopen_bridge_reads_and_writes_entries_and_holds_back_on_a_bus_fault() -> Result<(), String>
{
    let (in_topic, out_topic) = (topic("can_in"), topic("can_out"));
    let layout = |index: &str| {
        format!(
            "endianness = \"le\"\n\
             [[routes.fields]]\nmsg = \"door_id\"\naddress = \"{index}:01\"\ntype = \"u16\"\n\
             [[routes.fields]]\nmsg = \"release\"\naddress = \"{index}:02\"\ntype = \"bool\"\n\
             [[routes.fields]]\nmsg = \"life_sign\"\naddress = \"{index}:0x03\"\ntype = \"u32\"\n"
        )
    };
    let endpoint = "kind = \"canopen\", node_id = 5";
    let manifest = common::manifest(&format!(
        "{}{}",
        common::route("status", "in", &in_topic, endpoint, &layout("0x2000")),
        common::route("command", "out", &out_topic, endpoint, &layout("0x2100")),
    ))?;
    let [status, command] = manifest.routes.as_slice() else {
        return Err("two routes".to_owned());
    };
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &in_topic)?;
    let mut subscriber = door_subscriber(&peer, &in_topic)?;
    let mut publisher = door_publisher(&peer, &out_topic)?;
    let gateway = join("gateway")?;
    let mut endpoints = EndpointManager::new(&gateway);
    let stack = Rc::new(RefCell::new(CanStack::default()));
    stack.borrow_mut().entries = vec![
        ((0x2000, 1), vec![0x02, 0x01]),
        ((0x2000, 2), vec![1]),
        ((0x2000, 3), vec![7, 0, 0, 0]),
    ];
    let mut bridges: Vec<Box<dyn Bridge>> =
        vec![Box::new(CanBridge::new(Box::new(FakeCan(Rc::clone(&stack)))))];
    let mut pending =
        vec![Pending { bridge: 0, route: status }, Pending { bridge: 0, route: command }];
    assert!(wait_until(LIMIT, || {
        bind_pending(&mut bridges, &mut endpoints, &mut pending).is_ok() && pending.is_empty()
    }));
    assert_eq!(stack.borrow().opened.last(), Some(&5), "one node serves both routes");

    let mut seen = None;
    assert!(wait_until(LIMIT, || {
        let sent = publisher.publish(&MESSAGE);
        for bridge in &mut bridges {
            bridge.cycle(&mut endpoints);
        }
        seen = seen.take().or_else(|| common::next_message(&mut subscriber));
        sent && seen.is_some() && stack.borrow().written.len() >= 3
    }));
    assert_eq!(seen.ok_or("a message")?, MESSAGE);
    let written = stack.borrow().written.get(..3).map(<[_]>::to_vec);
    assert_eq!(
        written,
        Some(vec![
            ((0x2100, 1), vec![0x02, 0x01]),
            ((0x2100, 2), vec![1]),
            ((0x2100, 3), vec![7, 0, 0, 0]),
        ])
    );

    stack.borrow_mut().fault = true;
    let stale = endpoints.counters(0).stale;
    for bridge in &mut bridges {
        bridge.cycle(&mut endpoints);
    }
    assert_eq!(endpoints.counters(0).stale, stale + 1);
    let checks = collect_health(&endpoints, &mut bridges, 2, &[]);
    let levels: Vec<(&str, Level)> =
        checks.iter().map(|check| (check.name.as_str(), check.level)).collect();
    assert_eq!(
        levels,
        [
            ("gateway/routes", Level::Warn),
            ("gateway/cycle", Level::Warn),
            ("gateway/pending", Level::Ok),
            ("bridge/canopen", Level::Error)
        ],
        "{checks:?}"
    );
    drop(bridges);
    assert_eq!(stack.borrow().closed, [5]);
    Ok(())
}

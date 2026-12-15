//! C++ adapter processes over the plugin headers, as an application builds them. The example
//! gateway and the probe adapter (`test/probe_adapter.cpp`) carry a message through a C++
//! bridge and through C++ TRDP and `CANopen` drivers. The probe's bridge calls every function
//! of `Endpoints` and `EndpointParams` and reports what each returned. A refusal or an
//! exception of adapter code ends the start with its exit class, and an exception in the
//! run faults the bridge: the gateway never aborts.
//!
//! `CMake` builds the two programs into `build/`; `HYPHA_GATEWAY_BUILD_DIR` names another
//! build tree, as `scripts/sanitize.sh` does.

mod common;

use std::path::PathBuf;
use std::process::{Child, Command, Stdio};

use common::{FIELDS, LIMIT, MESSAGE, door_publisher, door_subscriber, join, next_message, topic};
use hypha_sdk::SubscriberOptions;
use hypha_sdk::lifecycle::Exit;
use hypha_sdk::message::DecodeOwned;
use hypha_sdk::msgs::diagnostic_msgs::{DiagnosticArray, DiagnosticStatus};
use hypha_sdk::{BusNode, RawSubscriber};
use hypha_testkit::{unique_name, wait_until};

const EXAMPLE: &str = "examples/gateway/hypha_custom_gateway";
const PROBE: &str = "apps/hypha_gateway/gateway_probe_adapter";

/// A program of the `CMake` build tree.
fn built(program: &str) -> Result<PathBuf, String> {
    let tree = std::env::var_os("HYPHA_GATEWAY_BUILD_DIR").map_or_else(
        || PathBuf::from(concat!(env!("CARGO_MANIFEST_DIR"), "/../../build")),
        PathBuf::from,
    );
    let path = tree.join(program);
    if path.is_file() {
        Ok(path)
    } else {
        Err(format!("{} is not built; run: cmake --build build", path.display()))
    }
}

/// A running gateway process and its manifest file. A drop ends both.
struct Gateway {
    child: Child,
    manifest: PathBuf,
}

impl Drop for Gateway {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_file(&self.manifest);
    }
}

impl Gateway {
    /// Start `program` as node `node` on a manifest of `routes`, with the fault `fault`.
    fn start(program: &str, node: &str, routes: &str, fault: Option<&str>) -> Result<Self, String> {
        let manifest = std::env::temp_dir().join(format!("{node}.toml"));
        let text = format!("[cycle]\nrate_hz = 100\n[supervision]\nsilence_ms = 3600000\n{routes}");
        std::fs::write(&manifest, text).map_err(|error| error.to_string())?;
        let mut command = Command::new(built(program)?);
        command.arg(&manifest).arg(node).stdout(Stdio::null()).stderr(Stdio::piped());
        if let Some(fault) = fault {
            command.env("HYPHA_GATEWAY_FAULT", fault);
        }
        let child = command.spawn().map_err(|error| error.to_string())?;
        Ok(Self { child, manifest })
    }

    fn interrupt(&self) -> Result<(), String> {
        let sent = Command::new("kill")
            .args(["-INT", &self.child.id().to_string()])
            .status()
            .map_err(|error| error.to_string())?;
        if sent.success() { Ok(()) } else { Err("the signal was not sent".to_owned()) }
    }

    /// The exit code of the process and what it wrote to standard error.
    fn ended(mut self) -> Result<(Option<i32>, String), String> {
        let mut status = None;
        wait_until(LIMIT, || {
            status = self.child.try_wait().ok().flatten();
            status.is_some()
        });
        let status = status.ok_or("the gateway did not end")?;
        let mut said = String::new();
        if let Some(mut stderr) = self.child.stderr.take() {
            std::io::Read::read_to_string(&mut stderr, &mut said)
                .map_err(|error| error.to_string())?;
        }
        Ok((status.code(), said))
    }
}

/// The out route and the in route of the bridge `kind`, as the probe adapter's drivers
/// expect them. `change` replaces a part of the text, for a route the adapter refuses.
fn routes(kind: &str, out_topic: &str, in_topic: &str, change: (&str, &str)) -> String {
    let entries = |index: &str| {
        format!(
            "endianness = \"le\"\n\
             [[routes.fields]]\nmsg = \"door_id\"\naddress = \"{index}:01\"\ntype = \"u16\"\n\
             [[routes.fields]]\nmsg = \"release\"\naddress = \"{index}:02\"\ntype = \"bool\"\n\
             [[routes.fields]]\nmsg = \"life_sign\"\naddress = \"{index}:03\"\ntype = \"u32\"\n"
        )
    };
    let trdp = |com_id: u32| {
        format!("kind = \"trdp\", com_id = {com_id}, ip = \"239.1.1.1\", period_ms = 100")
    };
    let can = "kind = \"canopen\", node_id = 5";
    let noted = "kind = \"probe\", label = \"out\", channel = 1, note = \"n\", limit = 3, \
                 gain = 0.5, flag = true";
    let addressed = format!(
        "endianness = \"be\"\n{}",
        FIELDS.replace("type = \"u16\"", "type = \"u16\"\naddress = \"ch1:door_id\"")
    );
    let (out_route, in_route) = match kind {
        "demo_bus" => (
            common::route(
                "out",
                "out",
                out_topic,
                "kind = \"demo_bus\", channel = 1, loopback = true",
                FIELDS,
            ),
            common::route("in", "in", in_topic, "kind = \"demo_bus\", channel = 1", FIELDS),
        ),
        "udp" => {
            let port = free_port();
            let udp = format!("kind = \"udp\", ip = \"127.0.0.1\", port = {port}");
            (
                common::route("out", "out", out_topic, &udp, FIELDS),
                common::route("in", "in", in_topic, &udp, FIELDS),
            )
        }
        "trdp" => (
            common::route("out", "out", out_topic, &trdp(1002), FIELDS),
            common::route("in", "in", in_topic, &trdp(1001), FIELDS),
        ),
        "canopen" => (
            common::route("out", "out", out_topic, can, &entries("0x2100")),
            common::route("in", "in", in_topic, can, &entries("0x2000")),
        ),
        _ => (
            common::route("out", "out", out_topic, noted, &addressed),
            common::route(
                "in",
                "in",
                in_topic,
                "kind = \"probe\", label = \"in\", channel = 2",
                FIELDS,
            ),
        ),
    };
    [out_route, in_route].concat().replace(change.0, change.1)
}

/// A UDP port of the loopback interface that was free a moment ago; 9 when none is.
fn free_port() -> u16 {
    std::net::UdpSocket::bind("127.0.0.1:0")
        .and_then(|socket| socket.local_addr())
        .map_or(9, |address| address.port())
}

fn diagnostics_of(peer: &BusNode, node: &str) -> Result<RawSubscriber, String> {
    peer.subscribe_raw_with_schema(
        &format!("/{node}/diagnostics"),
        DiagnosticArray::TYPE_NAME,
        DiagnosticArray::SCHEMA_HASH,
        SubscriberOptions::default(),
    )
}

/// Wait for a report in which the status `name` passes `wanted`. The last status of that
/// name, and whether it passed.
fn status_where(
    diagnostics: &mut RawSubscriber,
    name: &str,
    mut wanted: impl FnMut(&DiagnosticStatus) -> bool,
) -> (Option<DiagnosticStatus>, bool) {
    let mut seen = None;
    let found = wait_until(LIMIT, || {
        let array =
            next_message(diagnostics).and_then(|bytes| DiagnosticArray::decode_from(&bytes).ok());
        let status =
            array.and_then(|array| array.status.into_iter().find(|status| status.name == name));
        let passed = status.as_ref().is_some_and(&mut wanted);
        seen = status.or(seen.take());
        passed
    });
    (seen, found)
}

fn value<'status>(status: &'status DiagnosticStatus, key: &str) -> Option<&'status str> {
    status.values.iter().find(|pair| pair.key == key).map(|pair| pair.value.as_str())
}

#[test]
fn a_cpp_bridge_and_cpp_drivers_carry_a_message_from_the_bus_to_the_bus() -> Result<(), String> {
    // Each row: the program, the bridge, and what the adapter says as the gateway gives its
    // objects back at the end.
    let trdp = ["closed ComId 1001", "closed ComId 1002", "destroyed the TRDP driver"];
    let rows: [(&str, &str, &[&str]); 6] = [
        (EXAMPLE, "demo_bus", &[]),
        (EXAMPLE, "udp", &[]),
        (PROBE, "udp", &[]),
        (PROBE, "probe", &["destroyed the bridge"]),
        (PROBE, "trdp", &trdp),
        (PROBE, "canopen", &["closed node 5", "destroyed the CANopen driver"]),
    ];
    for (program, kind, returned) in rows {
        let (out_topic, in_topic) = (topic("command"), topic("echo"));
        let peer = join("peer")?;
        let mut command = door_publisher(&peer, &out_topic)?;
        let _echo_stream = door_publisher(&peer, &in_topic)?;
        let mut echo = door_subscriber(&peer, &in_topic)?;
        let text = routes(kind, &out_topic, &in_topic, ("", ""));
        let gateway = Gateway::start(program, &unique_name("gateway"), &text, None)?;

        // Bus, the gateway's plan, the C++ side, the plan again, bus.
        let mut carried = None;
        let arrived = wait_until(LIMIT, || {
            let sent = command.publish(&MESSAGE);
            carried = next_message(&mut echo);
            sent && carried.is_some()
        });
        gateway.interrupt()?;
        let (code, said) = gateway.ended()?;
        assert!(arrived, "{kind}: {said}");
        assert_eq!(carried.as_deref(), Some(MESSAGE.as_slice()), "{kind}");
        assert_eq!(code, Some(Exit::Clean.code()), "{kind}: {said}");
        for line in returned {
            assert!(said.contains(line), "{kind}: no `{line}` in: {said}");
        }
    }
    Ok(())
}

#[test]
fn the_probe_bridge_sees_its_routes_and_each_endpoint_call_answers() -> Result<(), String> {
    let (out_topic, in_topic) = (topic("command"), topic("echo"));
    let peer = join("peer")?;
    let mut command = door_publisher(&peer, &out_topic)?;
    let _echo_stream = door_publisher(&peer, &in_topic)?;
    let node = unique_name("gateway");
    let mut diagnostics = diagnostics_of(&peer, &node)?;
    let text = routes("probe", &out_topic, &in_topic, ("", ""));
    let gateway = Gateway::start(PROBE, &node, &text, None)?;
    let check = format!("{node}: bridge/probe");

    // Before any bus message: the calls that need none, and the routes as the bridge got them.
    let (before, found) =
        status_where(&mut diagnostics, &check, |status| status.message.starts_with("first="));
    let before = before.filter(|_| found).ok_or("the probe reported its first cycle")?;
    assert_eq!(before.level, DiagnosticStatus::WARN, "{before:?}");
    let fields = "door_id@0+2:0/0[ch1:door_id],release@2+1:7/1[-],life_sign@4+4:0/0[-],";
    let expected = format!(
        "first=waiting incoming=waiting unknown=waiting short=refused outgoing=invalid \
         counted=111 none=000 \
         | in: route=in topic={in_topic} kind=probe dir=in be=1 size=8 min=0 dataset=8 \
         channel=2 note=- limit=- gain=- flag=- closed=10 \
         fields=door_id@0+2:0/0[-],release@2+1:7/1[-],life_sign@4+4:0/0[-], \
         | out: route=out topic={out_topic} kind=probe dir=out be=1 size=8 min=0 dataset=8 \
         channel=1 note=n limit=3 gain=0.500000 flag=1 closed=10 fields={fields}"
    );
    assert_eq!(before.message, expected);

    // After one message: it was carried, and a dropped dataset waits for the next.
    let (after, found) = status_where(&mut diagnostics, &check, |status| {
        command.publish(&MESSAGE) && status.level == DiagnosticStatus::OK
    });
    let after = after.filter(|_| found).ok_or("the probe carried a message")?;
    assert!(after.message.contains("none=000 carried=ok dropped=waiting | in:"), "{after:?}");

    // What the bridge counted reached the routes' own counters.
    let route = |name: &str| format!("{node}: route {name}");
    let (out_route, _) = status_where(&mut diagnostics, &route("out"), |_| true);
    let (in_route, _) = status_where(&mut diagnostics, &route("in"), |_| true);
    let (out_route, in_route) =
        (out_route.ok_or("the out route")?, in_route.ok_or("the in route")?);
    assert_eq!(value(&out_route, "refused_fieldbus"), Some("1"), "{out_route:?}");
    assert_eq!(value(&in_route, "refused_size"), Some("1"), "{in_route:?}");
    assert_ne!(value(&in_route, "forwarded"), Some("0"), "{in_route:?}");

    gateway.interrupt()?;
    let (code, said) = gateway.ended()?;
    assert_eq!(code, Some(Exit::Clean.code()), "{said}");
    Ok(())
}

#[test]
fn a_refusal_or_an_exception_before_the_run_ends_the_start_with_its_text() -> Result<(), String> {
    let (config, runtime) = (Exit::Configuration.code(), Exit::Runtime.code());
    let none = ("", "");
    // Each row: the fault, the bridge, a change of its routes, the exit code, and the text.
    let rows = [
        (Some("create"), "probe", none, runtime, "the bridge factory threw: boom"),
        (Some("trdp_create"), "trdp", none, runtime, "the TRDP driver factory threw: boom"),
        (Some("can_create"), "canopen", none, runtime, "the CANopen driver factory threw: boom"),
        (Some("add"), "probe", none, runtime, "Bridge::add threw: boom"),
        (Some("trdp_open"), "trdp", none, runtime, "ITrdpDriver::openSink threw: boom"),
        (Some("can_open"), "canopen", none, runtime, "ICanOdDriver::open threw: boom"),
        (Some("create_refused"), "probe", none, config, "no probe here"),
        (Some("create_null"), "probe", none, runtime, "bridge factory returned null"),
        (Some("add_refused"), "probe", none, config, "the probe refuses the route"),
        (Some("trdp_create_refused"), "trdp", none, runtime, "no TRDP interface"),
        (Some("can_create_refused"), "canopen", none, runtime, "no CAN interface"),
        // What the adapter's own code refuses: a missing key, a key out of range, a port
        // and a node its driver does not serve.
        (None, "probe", ("label = \"in\", ", ""), config, "label"),
        (None, "probe", ("channel = 2", "channel = 256"), config, "channel"),
        (None, "probe", ("limit = 3", "limit = \"3\""), config, "limit"),
        (None, "probe", ("flag = true", "flag = true, typo = 1"), config, "typo"),
        (None, "trdp", ("period_ms = 100", "period_ms = 200"), runtime, "200 ms 8 bytes"),
        (None, "canopen", ("node_id = 5", "node_id = 6"), runtime, "node 6"),
    ];
    let (out_topic, in_topic) = (topic("command"), topic("echo"));
    let peer = join("peer")?;
    let _streams = (door_publisher(&peer, &out_topic)?, door_publisher(&peer, &in_topic)?);
    for (fault, kind, change, exit, text) in rows {
        let text_of_routes = routes(kind, &out_topic, &in_topic, change);
        let gateway = Gateway::start(PROBE, &unique_name("gateway"), &text_of_routes, fault)?;
        let (code, said) = gateway.ended()?;
        assert_eq!(code, Some(exit), "{fault:?} {change:?}: {said}");
        assert!(said.contains(text), "{fault:?} {change:?}: {said}");
    }
    Ok(())
}

#[test]
fn an_exception_in_the_run_faults_the_bridge_and_the_gateway_reports_it() -> Result<(), String> {
    // Each row: the fault, the bridge of the routes, and the level and text of its check.
    let error = DiagnosticStatus::ERROR;
    let rows = [
        ("cycle", "probe", error, "Bridge::cycle threw: boom"),
        ("health", "probe", error, "Bridge::health threw: boom"),
        ("trdp_process", "trdp", DiagnosticStatus::WARN, "1 sink(s) corrupt"),
        ("can_state", "canopen", error, "bus fault"),
    ];
    let (out_topic, in_topic) = (topic("command"), topic("echo"));
    let peer = join("peer")?;
    let _streams = (door_publisher(&peer, &out_topic)?, door_publisher(&peer, &in_topic)?);
    for (fault, kind, level, text) in rows {
        let node = unique_name("gateway");
        let mut diagnostics = diagnostics_of(&peer, &node)?;
        let text_of_routes = routes(kind, &out_topic, &in_topic, ("", ""));
        let gateway = Gateway::start(PROBE, &node, &text_of_routes, Some(fault))?;
        let (seen, reported) =
            status_where(&mut diagnostics, &format!("{node}: bridge/{kind}"), |status| {
                status.level == level && status.message.contains(text)
            });

        // The process lives on and stops cleanly.
        gateway.interrupt()?;
        let (code, said) = gateway.ended()?;
        assert!(reported, "{fault}: the check read {seen:?}\n{said}");
        assert_eq!(code, Some(Exit::Clean.code()), "{fault}: {said}");
        assert!(said.contains("threw: boom"), "{fault}: {said}");
    }
    Ok(())
}

//! A C++ adapter process over the plugin headers, as an application builds it. The example
//! gateway carries a message through its C++ bridge, and an exception that escapes adapter
//! code stays on its side of the interface: the gateway refuses the start or reports the
//! fault, and it never aborts.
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
use hypha_testkit::{unique_name, wait_until};

const EXAMPLE: &str = "examples/gateway/hypha_custom_gateway";
const FAULTY: &str = "apps/hypha_gateway/gateway_fault_adapter";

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

#[test]
fn the_example_gateway_carries_a_message_through_its_cpp_bridge() -> Result<(), String> {
    let (out_topic, in_topic) = (topic("command"), topic("echo"));
    let demo = |more: &str| format!("kind = \"demo_bus\", channel = 1{more}");
    let routes = [
        common::route("out", "out", &out_topic, &demo(", loopback = true"), FIELDS),
        common::route("in", "in", &in_topic, &demo(""), FIELDS),
    ]
    .concat();
    let peer = join("peer")?;
    let mut command = door_publisher(&peer, &out_topic)?;
    let _echo_stream = door_publisher(&peer, &in_topic)?;
    let mut echo = door_subscriber(&peer, &in_topic)?;
    let gateway = Gateway::start(EXAMPLE, &unique_name("gateway"), &routes, None)?;

    // Bus, the gateway's plan, the C++ bridge's frame map, the plan again, bus.
    let mut carried = None;
    assert!(wait_until(LIMIT, || {
        let sent = command.publish(&MESSAGE);
        carried = next_message(&mut echo);
        sent && carried.is_some()
    }));
    assert_eq!(carried.as_deref(), Some(MESSAGE.as_slice()));

    gateway.interrupt()?;
    let (code, said) = gateway.ended()?;
    assert_eq!(code, Some(Exit::Clean.code()), "{said}");
    Ok(())
}

/// A route of the faulty adapter's bridge of `kind`.
fn faulty_route(kind: &str, topic: &str) -> String {
    let canopen = "endianness = \"le\"\n[[routes.fields]]\nmsg = \"door_id\"\naddress = \"0x2000:01\"\ntype = \"u16\"\n";
    match kind {
        "trdp" => {
            let endpoint = "kind = \"trdp\", com_id = 1001, ip = \"239.1.1.1\", period_ms = 100";
            common::route("door", "in", topic, endpoint, FIELDS)
        }
        "canopen" => common::route("door", "in", topic, "kind = \"canopen\", node_id = 5", canopen),
        _ => common::route("door", "in", topic, "kind = \"faulty\"", FIELDS),
    }
}

#[test]
fn an_exception_before_the_run_refuses_the_start_with_its_text() -> Result<(), String> {
    // Each row: the fault, the bridge of the route, and what names the function that threw.
    let rows = [
        ("create", "faulty", "the bridge factory threw: boom"),
        ("trdp_create", "trdp", "the TRDP driver factory threw: boom"),
        ("can_create", "canopen", "the CANopen driver factory threw: boom"),
        ("add", "faulty", "Bridge::add threw: boom"),
        ("trdp_open", "trdp", "ITrdpDriver::openSink threw: boom"),
        ("can_open", "canopen", "ICanOdDriver::open threw: boom"),
    ];
    let door_topic = topic("door");
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &door_topic)?;
    for (fault, kind, text) in rows {
        let routes = faulty_route(kind, &door_topic);
        let gateway = Gateway::start(FAULTY, &unique_name("gateway"), &routes, Some(fault))?;
        let (code, said) = gateway.ended()?;
        assert_eq!(code, Some(Exit::Runtime.code()), "{fault}: {said}");
        assert!(said.contains(text), "{fault}: {said}");
    }
    Ok(())
}

#[test]
fn an_exception_in_the_run_faults_the_bridge_and_the_gateway_reports_it() -> Result<(), String> {
    // Each row: the fault, the bridge of the route, and the level and text of its check.
    let error = DiagnosticStatus::ERROR;
    let rows = [
        ("cycle", "faulty", error, "Bridge::cycle threw: boom"),
        ("health", "faulty", error, "Bridge::health threw: boom"),
        ("trdp_process", "trdp", DiagnosticStatus::WARN, "1 sink(s) corrupt"),
        ("can_state", "canopen", error, "bus fault"),
    ];
    let door_topic = topic("door");
    let peer = join("peer")?;
    let _stream = door_publisher(&peer, &door_topic)?;
    for (fault, kind, level, text) in rows {
        let node = unique_name("gateway");
        let mut diagnostics = peer.subscribe_raw_with_schema(
            &format!("/{node}/diagnostics"),
            DiagnosticArray::TYPE_NAME,
            DiagnosticArray::SCHEMA_HASH,
            SubscriberOptions::default(),
        )?;
        let gateway = Gateway::start(FAULTY, &node, &faulty_route(kind, &door_topic), Some(fault))?;
        let check = format!("{node}: bridge/{kind}");
        let mut seen = None;
        let reported = wait_until(LIMIT, || {
            let array = next_message(&mut diagnostics)
                .and_then(|bytes| DiagnosticArray::decode_from(&bytes).ok());
            let status = array
                .and_then(|array| array.status.into_iter().find(|status| status.name == check));
            let found = status
                .as_ref()
                .is_some_and(|status| status.level == level && status.message.contains(text));
            seen = status.or(seen.take());
            found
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

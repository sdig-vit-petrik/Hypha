//! `run_gateway` ends with the exit class of the failure, before any cycle runs.

use hypha_gateway::bridge::{Bridge, BridgeFactory};
use hypha_gateway::run::run_gateway;
use hypha_gateway::udp::UdpBridge;
use hypha_gateway::{Cause, Refused};
use hypha_sdk::lifecycle::Exit;
use hypha_testkit::unique_name;

fn udp() -> BridgeFactory {
    Box::new(|| Ok(Box::new(UdpBridge::new()) as Box<dyn Bridge>))
}

/// A manifest file of one TRDP route, which no UDP bridge handles.
fn manifest_file() -> Result<String, String> {
    let path = std::env::temp_dir().join(format!("{}.toml", unique_name("gateway")));
    let text = "[cycle]\nrate_hz = 100\n[[routes]]\nname = \"door\"\ndirection = \"in\"\n\
        shm_topic = \"/door\"\nmsg_type = \"train_msgs/DoorCommand\"\n\
        endpoint = { kind = \"trdp\", com_id = 1, ip = \"239.1.1.1\", period_ms = 100 }\n\
        dataset_size = 2\n[[routes.fields]]\nmsg = \"door_id\"\noffset = 0\ntype = \"u16\"\n";
    std::fs::write(&path, text).map_err(|error| error.to_string())?;
    path.into_os_string().into_string().map_err(|_| "a temporary path of UTF-8".to_owned())
}

#[test]
fn a_failure_before_the_run_gives_its_exit_class() -> Result<(), String> {
    let manifest = manifest_file()?;
    let node = unique_name("gateway");
    let args = |rest: &[&str]| -> Vec<String> {
        std::iter::once("gateway").chain(rest.iter().copied()).map(str::to_owned).collect()
    };
    let broken: BridgeFactory =
        Box::new(|| Err(Refused::new(Cause::Backend, "TRDP driver: no interface")));
    let cases: [(Vec<String>, Vec<BridgeFactory>, Exit); 7] = [
        (args(&[]), vec![udp()], Exit::Usage),
        (args(&["a", "b", "c"]), vec![udp()], Exit::Usage),
        (args(&[&manifest]), Vec::new(), Exit::Configuration),
        (args(&["/nonexistent/gateway.toml"]), vec![udp()], Exit::Configuration),
        (args(&[&manifest, &node]), vec![udp(), udp()], Exit::Configuration),
        (args(&[&manifest, &node]), vec![udp()], Exit::Configuration),
        (args(&[&manifest, &node]), vec![broken], Exit::Runtime),
    ];
    for (args, factories, exit) in cases {
        assert_eq!(run_gateway(&args, "gateway", &factories), exit.code(), "{args:?}");
    }
    std::fs::remove_file(&manifest).map_err(|error| error.to_string())
}

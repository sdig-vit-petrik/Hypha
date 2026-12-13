//! `bus_udp_bridge`: the UDP routes of a gateway manifest (`docs/gateway.md`).

use std::process::ExitCode;

use hypha_gateway::bridge::{Bridge, BridgeFactory};
use hypha_gateway::run::run_gateway;
use hypha_gateway::udp::UdpBridge;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().collect();
    let udp: BridgeFactory = Box::new(|| Ok(Box::new(UdpBridge::new()) as Box<dyn Bridge>));
    let code = run_gateway(&args, "bus_udp_bridge", &[udp]);
    // An exit code of a node fits a byte; any other reads as a failed run.
    ExitCode::from(u8::try_from(code).unwrap_or(70))
}

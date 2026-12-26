//! `hypha foxglove` -- live WebSocket bridge to Foxglove Studio.

use crate::cli::{connect, parse_cli};
use clap::Parser;
use hypha_sdk::{BusNode, StreamFollower, StreamSelector};
use hypha_tools::following::{Following, IDLE_WAIT};
use hypha_tools::foxglove::{BridgeConfig, FOXGLOVE_SUBPROTOCOL, FoxgloveBridge, ServerOptions};
use hypha_tools::stream::follow_error_text;
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Command line of `hypha foxglove`.
#[derive(Debug, Parser)]
#[command(
    name = "hypha foxglove",
    about = "Bridges live hypha topics to Foxglove Studio over WebSocket."
)]
struct Cli {
    /// WebSocket listen port.
    #[arg(
        short = 'p',
        long,
        value_name = "port",
        default_value_t = 8765,
        allow_hyphen_values = true
    )]
    port: u16,
    /// Listen address.
    #[arg(
        short = 'a',
        long,
        value_name = "addr",
        default_value = "0.0.0.0",
        allow_hyphen_values = true
    )]
    address: String,
    /// Drop a sample that waited longer for its client.
    #[arg(long, value_name = "ms", default_value_t = 500, value_parser = parse_latency_ms, allow_hyphen_values = true)]
    max_latency: u64,
    /// Maximum frame rate per topic (e.g. 5.0 for cellular).
    #[arg(long, value_name = "Hz", default_value_t = 0.0, allow_hyphen_values = true)]
    max_rate: f64,
    /// Topic patterns to serve (default: every topic).
    #[arg(long, num_args = 0.., value_name = "pattern")]
    topics: Vec<String>,
    /// Let viewers publish on the bus (Foxglove's Publish and Teleop panels). Whoever reaches
    /// the port can then command the system.
    #[arg(long)]
    allow_publish: bool,
}

/// Reads `--max-latency` in milliseconds, which must be above zero.
fn parse_latency_ms(text: &str) -> Result<u64, String> {
    text.parse::<u64>()
        .ok()
        .filter(|millis| *millis > 0)
        .ok_or_else(|| format!("bad --max-latency value '{text}'"))
}

/// Pending samples one followed topic may buffer: zero, the default queue of every topic
/// (32 samples, `DEFAULT_QUEUE`).
const SUBSCRIPTION_DEPTH: usize = 0;
/// Samples served per pass, so one busy topic cannot hold the loop open.
const DRAIN_BUDGET_PER_PASS: usize = 512;

/// Follows the streams the bridge reads with (`serving`) or without a client connected.
fn follow(
    bus: &Arc<BusNode>,
    bridge: &FoxgloveBridge,
    serving: bool,
) -> Result<Following, ExitCode> {
    let follower = StreamFollower::new(
        bridge.subscription_patterns(serving),
        StreamSelector::default(),
        SUBSCRIPTION_DEPTH,
    );
    Following::start(bus, follower).map_err(|error| {
        eprintln!("hypha foxglove: cannot follow the bus: {error}");
        ExitCode::FAILURE
    })
}

/// Runs the tool; `args` is the whole command line, `args[0]` the name it shows.
pub(crate) fn main(args: Vec<String>) -> ExitCode {
    let cli: Cli = match parse_cli(&args) {
        Ok(cli) => cli,
        Err(code) => return code,
    };
    let bus = match connect("hypha foxglove: ", "hypha_foxglove_bridge") {
        Ok(bus) => Arc::new(bus),
        Err(code) => return code,
    };

    let server_options = ServerOptions {
        address: cli.address,
        port: cli.port,
        max_frame_age: Duration::from_millis(cli.max_latency),
        publish_on: cli.allow_publish.then(|| Arc::clone(&bus)),
    };
    let address = server_options.address.clone();
    let config = BridgeConfig { topics: cli.topics, max_rate_hz: cli.max_rate, server_options };
    let bridge = match FoxgloveBridge::start(config) {
        Ok(b) => b,
        Err(e) => {
            eprintln!(
                "hypha foxglove: failed to bind and start WebSocket server on {address}:{}: {e}",
                cli.port
            );
            return ExitCode::FAILURE;
        }
    };

    println!("===============================================================");
    println!(" hypha_foxglove_bridge is listening on ws://{address}:{}", bridge.local_port());
    println!(" Subprotocol: {FOXGLOVE_SUBPROTOCOL}");
    println!(" Open Foxglove Studio -> Open connection -> Foxglove WebSocket");
    println!(" URL: ws://localhost:{}", bridge.local_port());
    println!("===============================================================\n");

    // While no client is connected the bridge reads `/tf_static` alone, so it costs the bus and
    // its publishers next to nothing; the first client switches it to every served topic.
    let mut serving = false;
    let mut follower = match follow(&bus, &bridge, serving) {
        Ok(following) => following,
        Err(code) => return code,
    };
    bridge.set_listing(&bus, follower.listing());

    let mut last_health_log = Instant::now();
    let mut told = None;
    while bus.ok() {
        let has_clients = bridge.client_count() > 0;
        if has_clients != serving {
            serving = has_clients;
            if !serving {
                bridge.go_idle();
            }
            // The old follower lets go of its streams before the new one subscribes.
            drop(follower);
            follower = match follow(&bus, &bridge, serving) {
                Ok(following) => following,
                Err(code) => return code,
            };
            bridge.set_listing(&bus, follower.listing());
            told = None;
        }
        let passed = follower.pass(&bus);
        // A listing may have come with a refused stream too; an unchanged graph sends nothing.
        if !matches!(passed, Ok(false)) {
            bridge.set_listing(&bus, follower.listing());
        }
        if let Err(error) = passed
            && told.as_ref() != Some(&error)
        {
            eprintln!("hypha foxglove: {}", follow_error_text(&bus, &error));
            told = Some(error);
        }
        // Before the samples, so a client takes them at the time they came.
        if serving {
            bridge.send_host_time();
        }
        let mut drained = 0_usize;
        while drained < DRAIN_BUDGET_PER_PASS {
            let next = follower.next_sample().unwrap_or_else(|error| {
                eprintln!("hypha foxglove: {error}");
                None
            });
            let Some(sample) = next else { break };
            drained = drained.saturating_add(1);
            if let (Some(identity), Some(bytes)) = (sample.identity(), sample.bytes()) {
                bridge.on_bus_sample(&bus, &identity, bytes);
            }
        }

        if last_health_log.elapsed() >= Duration::from_secs(10) {
            last_health_log = Instant::now();
            println!(
                "Foxglove bridge health: {} active client(s), {} channel(s) registered",
                bridge.client_count(),
                bridge.channel_count()
            );
        }

        // A full pass left samples queued: read on. Otherwise block until a stream sends, or
        // until a client may have connected or left.
        if drained < DRAIN_BUDGET_PER_PASS
            && let Err(error) = follower.wait(&bus, IDLE_WAIT)
        {
            eprintln!("hypha foxglove: {error}");
            return ExitCode::FAILURE;
        }
    }

    println!("\nhypha_foxglove_bridge: shutting down...");
    ExitCode::SUCCESS
}

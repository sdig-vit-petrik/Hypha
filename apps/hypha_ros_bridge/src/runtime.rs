//! Bridge startup, worker loops, and shutdown coordination.

use std::sync::Arc;
use std::sync::atomic::AtomicBool;
use std::time::Duration;

use clap::Parser;
use clap::error::ErrorKind;
use hypha_sdk::{BusNode, WaitSet};
use roslibrust::ros1::NodeHandle;

use crate::error::BridgeError;

/// Time a bus loop serves the node between two of its own passes.
const BUS_WAIT: Duration = Duration::from_millis(10);

/// Command-line configuration for the bridge.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BridgeConfig {
    /// ROS master XMLRPC URI.
    pub master_uri: String,
    /// ROS and hypha node name.
    pub node_name: String,
}

/// Command line of `hypha_ros_bridge`.
#[derive(Debug, Parser)]
#[command(name = "hypha_ros_bridge")]
struct Cli {
    /// ROS master XMLRPC URI.
    #[arg(
        long = "master-uri",
        value_name = "uri",
        default_value = "http://localhost:11311",
        allow_hyphen_values = true
    )]
    master_uri: String,
    /// ROS and hypha node name.
    #[arg(
        long = "node-name",
        value_name = "name",
        default_value = "hypha_ros_bridge",
        allow_hyphen_values = true
    )]
    node_name: String,
}

/// Parses bridge command-line arguments. The first item is the program name.
///
/// # Errors
///
/// Returns an error for an unknown flag, a missing value, or an empty master URI or node name.
pub fn parse_args<I>(args: I) -> Result<Option<BridgeConfig>, BridgeError>
where
    I: IntoIterator<Item = String>,
{
    let cli = match Cli::try_parse_from(args) {
        Ok(cli) => cli,
        Err(error) if error.kind() == ErrorKind::DisplayHelp => {
            print!("{error}");
            return Ok(None);
        }
        Err(error) => return Err(BridgeError::Config(error.to_string())),
    };
    if cli.master_uri.is_empty() || cli.node_name.is_empty() {
        return Err(BridgeError::Config("master URI and node name must not be empty".into()));
    }
    Ok(Some(BridgeConfig { master_uri: cli.master_uri, node_name: cli.node_name }))
}

/// Runs the bridge from command-line arguments.
///
/// # Errors
///
/// Returns an error when startup, a worker, or shutdown setup fails.
pub fn run_with_args<I>(args: I) -> Result<(), BridgeError>
where
    I: IntoIterator<Item = String>,
{
    let Some(config) = parse_args(args)? else {
        return Ok(());
    };

    let stop = Arc::new(AtomicBool::new(false));
    install_stop_signal(&stop)?;
    run(&config, stop)
}

/// Runs the bridge until `stop` is set or a worker fails.
///
/// # Errors
///
/// Returns an error when startup, a worker, or shutdown fails.
pub fn run(config: &BridgeConfig, stop: Arc<AtomicBool>) -> Result<(), BridgeError> {
    let bus = BusNode::new(&config.node_name).map_err(BridgeError::Bus)?;
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .enable_all()
        .build()
        .map_err(|error| BridgeError::Runtime(error.to_string()))?;
    let ros = runtime.block_on(connect_ros(config))?;
    runtime.block_on(crate::automatic_runtime::run(bus, ros, config, stop))
}

/// Creates the `WaitSet` that a bus loop runs between its own passes. Its run
/// serves the node's housekeeping (latched replay, the simulated clock).
///
/// # Errors
/// Returns an error when the library refuses the `WaitSet` or the attachment.
pub(crate) fn schema_serving_waitset(bus: &BusNode) -> Result<WaitSet<'_>, BridgeError> {
    WaitSet::new(bus).map_err(BridgeError::Bus)
}

/// Serves the node for [`BUS_WAIT`]. This also paces the bus loop, which
/// reads its own subscribers between two calls.
///
/// # Errors
/// Returns an error when the run fails.
pub(crate) fn serve_bus(waitset: &mut WaitSet<'_>) -> Result<(), BridgeError> {
    waitset.run_for(BUS_WAIT).err().map_or(Ok(()), |error| Err(BridgeError::Bus(error)))
}

fn install_stop_signal(stop: &Arc<AtomicBool>) -> Result<(), BridgeError> {
    for signal in [signal_hook::consts::SIGINT, signal_hook::consts::SIGTERM] {
        signal_hook::flag::register(signal, Arc::clone(stop))
            .map_err(|error| BridgeError::Signal(error.to_string()))?;
    }
    Ok(())
}

async fn connect_ros(config: &BridgeConfig) -> Result<NodeHandle, BridgeError> {
    NodeHandle::new(&config.master_uri, &config.node_name)
        .await
        .map_err(BridgeError::ros_connection)
}

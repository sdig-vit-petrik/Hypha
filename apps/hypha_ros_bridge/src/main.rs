//! `hypha_ros_bridge` binary entry point.

use std::process::ExitCode;

fn main() -> ExitCode {
    hypha_ros_bridge::run_with_args(std::env::args())
}

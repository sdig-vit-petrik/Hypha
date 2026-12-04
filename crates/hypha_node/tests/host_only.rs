//! A process that installs no timeline source runs on host time alone (#579). It has no
//! simulated time: `HYPHA_USE_SIM_TIME` refuses the node with `NotAvailable`, and says
//! why. This is its own test binary, because the runtime suite installs the replay.

use hypha_node::safe::{self, Error};

#[test]
fn a_process_without_the_replay_refuses_a_node_on_simulated_time() {
    let name = hypha_testkit::unique_name("host_only");
    hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
    let refused = safe::node_create(&name, None, None).map(drop);
    hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
    assert_eq!(refused, Err(Error::NotAvailable));
    assert!(hypha_node::last_error::last_error().contains("HYPHA_USE_SIM_TIME"));
}

#[test]
fn a_process_without_the_replay_refuses_an_invalid_switch() {
    let name = hypha_testkit::unique_name("host_only_bad");
    hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "yes");
    let refused = safe::node_create(&name, None, None).map(drop);
    hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
    assert_eq!(refused, Err(Error::InvalidArgument));
}

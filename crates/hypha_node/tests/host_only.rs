//! A process that installs no timeline source runs on host time alone (#579). It has no
//! simulated time: `HYPHA_USE_SIM_TIME` refuses the node with `NotAvailable`, and says
//! why. A process that is put on simulated time through the C ABI refuses a cycle, which
//! needs the grid or the driver of a replay. This is its own test binary, because the runtime
//! suite installs the replay.
#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

use std::sync::Arc;

use hypha_node::HyphaClockDriverOptions;
use hypha_node::cycle::HyphaCycleTime;
use hypha_node::safe::{
    self, CallbackAction, CycleId, CycleSnapshots, CycleStepHandler, EmissionView, Error,
    HyphaWaitSet, ImageView,
};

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

#[test]
fn an_invalid_memory_lock_switch_refuses_the_node_and_an_off_one_does_not() {
    let name = hypha_testkit::unique_name("host_only_mlock");
    hypha_testkit::set_env("HYPHA_MLOCK", "yes");
    let refused = safe::node_create(&name, None, None).map(drop);
    assert_eq!(refused, Err(Error::InvalidArgument));
    assert!(hypha_node::last_error::last_error().contains("HYPHA_MLOCK"));
    hypha_testkit::set_env("HYPHA_MLOCK", "0");
    let created = safe::node_create(&name, None, None).map(drop);
    hypha_testkit::remove_env("HYPHA_MLOCK");
    assert_eq!(created, Ok(()), "0 leaves the default behaviour");
}

/// A step that does nothing: no test of this binary runs one.
struct IdleStep;

impl CycleStepHandler for IdleStep {
    fn step(
        &mut self,
        _image: &ImageView<'_>,
        _time: &HyphaCycleTime,
        _emission: &mut EmissionView<'_, '_>,
    ) -> CallbackAction {
        CallbackAction::Continue
    }
}

fn idle_cycle(set: &HyphaWaitSet, name: &str) -> CycleId {
    let adopt =
        |_: CycleId, _: &Arc<CycleSnapshots>| Box::new(IdleStep) as Box<dyn CycleStepHandler>;
    safe::cycle_create(set, name, 10_000_000, Some(adopt)).expect("a cycle")
}

#[test]
fn a_process_without_the_replay_refuses_a_cycle_on_simulated_time() {
    safe::clock_enable_sim_time(0).expect("simulated time of the process");
    let node = safe::node_create(&hypha_testkit::unique_name("host_only_cycle"), None, None)
        .expect("a node on host time");
    let lease = safe::node_default_waitset(&node).expect("the default WaitSet");
    let set = lease.waitset().expect("the WaitSet");
    let rate = idle_cycle(set, "rate");
    assert_eq!(safe::cycle_commit(set, rate), Err(Error::NotAvailable));
    assert!(safe::last_error().contains("a cycle on simulated time needs simulated time"));
    drop(lease);
    safe::node_destroy(&node);
    safe::clock_disable_sim_time();
}

#[test]
fn a_process_without_the_replay_refuses_a_clock_driver() {
    let node = safe::node_create(&hypha_testkit::unique_name("host_only_driver"), None, None)
        .expect("a node on host time");
    let lease = safe::node_default_waitset(&node).expect("the default WaitSet");
    let set = lease.waitset().expect("the WaitSet");
    let driver = idle_cycle(set, "driver");
    let options =
        HyphaClockDriverOptions { start_nanos: 0, timeout_nanos: 1_000_000, real_time_factor: 0.0 };
    safe::cycle_set_clock_driver(set, driver, options).expect("a driver");
    assert_eq!(safe::cycle_commit(set, driver), Err(Error::NotAvailable));
    assert!(safe::last_error().contains("a clock driver needs simulated time"));
    drop(lease);
    safe::node_destroy(&node);
}

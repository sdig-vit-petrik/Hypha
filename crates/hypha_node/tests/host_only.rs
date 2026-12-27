//! A node created with the `HostOnly` source runs on host time alone (#579). It has no
//! simulated time: `HYPHA_USE_SIM_TIME` refuses the node with `NotAvailable`, and says
//! why. A node of a process that is put on simulated time through the C ABI refuses a cycle,
//! which needs the grid or the driver of a replay. The vehicle build has this source alone.
#![cfg(test)]

use hypha_node::HyphaClockDriverOptions;
use hypha_node::safe::{self, CycleId, Error, HyphaWaitSet, Next};
use hypha_node::timeline::HostOnly;

#[test]
fn a_process_without_the_replay_refuses_a_node_on_simulated_time() {
    let name = hypha_testkit::unique_name("host_only");
    hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
    let refused = safe::node_create(&HostOnly, &name, None, None).map(drop);
    hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
    assert_eq!(refused, Err(Error::NotAvailable));
    assert!(hypha_node::last_error::last_error().contains("HYPHA_USE_SIM_TIME"));
}

#[test]
fn a_process_without_the_replay_refuses_an_invalid_switch() {
    let name = hypha_testkit::unique_name("host_only_bad");
    hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "yes");
    let refused = safe::node_create(&HostOnly, &name, None, None).map(drop);
    hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
    assert_eq!(refused, Err(Error::InvalidArgument));
}

#[test]
fn an_invalid_memory_lock_switch_refuses_the_node_and_an_off_one_does_not() {
    let name = hypha_testkit::unique_name("host_only_mlock");
    hypha_testkit::set_env("HYPHA_MLOCK", "yes");
    let refused = safe::node_create(&HostOnly, &name, None, None).map(drop);
    assert_eq!(refused, Err(Error::InvalidArgument));
    assert!(hypha_node::last_error::last_error().contains("HYPHA_MLOCK"));
    hypha_testkit::set_env("HYPHA_MLOCK", "0");
    let created = safe::node_create(&HostOnly, &name, None, None).map(drop);
    hypha_testkit::remove_env("HYPHA_MLOCK");
    assert_eq!(created, Ok(()), "0 leaves the default behaviour");
}

fn idle_cycle(set: &HyphaWaitSet, name: &str) -> CycleId {
    safe::cycle_create(set, name, 10_000_000).expect("a cycle")
}

#[test]
fn a_process_without_the_replay_runs_a_cycle_on_host_time() {
    let node =
        safe::node_create(&HostOnly, &hypha_testkit::unique_name("host_only_run"), None, None)
            .expect("a node on host time");
    let lease = safe::node_default_waitset(&node).expect("the default WaitSet");
    let set = lease.waitset().expect("the WaitSet");
    let rate = idle_cycle(set, "rate");
    safe::cycle_commit(set, rate).expect("a cycle on host time");
    let limit = Some(std::time::Duration::from_secs(60));
    let mut steps = 0;
    let report = loop {
        match safe::waitset_next(set, limit).expect("a run") {
            Next::Work(work) => {
                steps += 1;
                if steps == 2 {
                    set.shared.request_stop().expect("a stop request");
                }
                safe::waitset_done(set, work, Ok(())).expect("done");
            }
            Next::End(report) => break report,
        }
    };
    assert_eq!((steps, report.reason), (2, safe::HYPHA_RUN_REASON_STOPPED));
    drop(lease);
    safe::node_destroy(&node);
}

#[test]
fn a_process_without_the_replay_refuses_a_cycle_on_simulated_time() {
    safe::clock_enable_sim_time(0).expect("simulated time of the process");
    let node =
        safe::node_create(&HostOnly, &hypha_testkit::unique_name("host_only_cycle"), None, None)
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
    let node =
        safe::node_create(&HostOnly, &hypha_testkit::unique_name("host_only_driver"), None, None)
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

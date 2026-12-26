//! `HYPHA_USE_SIM_TIME` is the only switch of simulated time; a node on it follows `/clock`,
//! and the clock outlives each node of the process. The parse of the switch is tested in
//! `hypha_cycle` (`clock_barrier`).

use std::sync::Arc;

use hypha_node::safe::{self, Error, HyphaNode};
use hypha_node::timeline::{FrameworkInput, FrameworkTopic};

use crate::common::step::stopper;
use crate::common::{
    Bus, CLOCK_MD5, HANG_LIMIT, MS, clock_publisher, cycle_answering, publish_clock, run,
    run_pulled, set_clock,
};

const VARIABLE: &str = "HYPHA_USE_SIM_TIME";

/// A node created with `HYPHA_USE_SIM_TIME` set to `value`, or unset, and the parameter
/// file `table`; the variable is unset again after the creation.
fn create(value: Option<&str>, table: Option<&str>) -> Result<Arc<HyphaNode>, Error> {
    let name = hypha_testkit::unique_name("sim_env");
    let file = table.map(|text| {
        let path = std::env::temp_dir().join(format!("{name}.toml"));
        std::fs::write(&path, text).expect("the parameter file");
        path
    });
    match value {
        Some(value) => hypha_testkit::set_env(VARIABLE, value),
        None => hypha_testkit::remove_env(VARIABLE),
    }
    let node = safe::node_create(
        hypha_replay::source(),
        &name,
        file.as_ref().and_then(|path| path.to_str()),
        None,
    );
    hypha_testkit::remove_env(VARIABLE);
    if let Some(path) = file {
        std::fs::remove_file(path).unwrap_or_default();
    }
    node
}

#[test]
fn the_variable_alone_switches_simulated_time_and_any_other_value_stops_the_node() {
    // Holds the binary's turn: the variable and the clock belong to the process.
    let _turn = Bus::new("sim_env_turn");
    let on = Ok(true);
    let off = Ok(false);
    let refused = Err(Error::InvalidArgument);
    let mut cases = vec![(None, None, off, "unset")];
    for value in ["0", "false", "FALSE", "False"] {
        cases.push((Some(value), None, off, value));
    }
    for value in ["1", "true", "TRUE", "True"] {
        cases.push((Some(value), None, on, value));
    }
    for value in ["", "yes", "2", "on", " 1", "follow"] {
        cases.push((Some(value), None, refused, value));
    }
    cases.extend([
        (Some("1"), Some("[node]\nname = \"sim_env\"\n"), on, "a file follows the variable"),
        (None, Some("use_sim_time = true\n"), off, "the key switches nothing on"),
        (Some("1"), Some("use_sim_time = false\n"), on, "the key switches nothing off"),
        (Some("maybe"), Some("use_sim_time = false\n"), refused, "the key saves no value"),
        (None, Some("use_sim_time = 1\n"), off, "a key of another type is no error"),
        (None, Some("use_sim_time = \"true\"\n"), off, "a key of another type is no error"),
    ]);
    for (value, table, expected, case) in cases {
        let created = create(value, table).map(|node| {
            let simulated = safe::clock_is_sim_time();
            safe::node_destroy(&node);
            simulated
        });
        safe::clock_disable_sim_time();
        assert_eq!(created, expected, "'{case}'");
    }
}

#[test]
fn a_clock_sample_wakes_a_waiting_cycle_on_simulated_time() {
    let bus = Bus::on_clock_topic("sim_cycle", false);
    let lease = bus.lease();
    let set = lease.waitset().expect("the WaitSet");
    let stop = stopper(set);
    let cycle = cycle_answering(set, 20 * MS, move |_| stop());
    cycle.commit(set);
    let clock = clock_publisher(&bus);
    // The first value gives the cycle its phase and runs no step.
    publish_clock(&clock, 1_000_000_000);
    run(set, 120 * MS);
    assert_eq!(cycle.steps(), 0, "the first clock value runs no step");
    // The next value passes the first deadline; it goes out once the run waits.
    let waiting = bus.sweeps();
    let report = std::thread::scope(|scope| {
        scope.spawn(|| {
            assert!(hypha_testkit::wait_until(HANG_LIMIT, || bus.sweeps() > waiting));
            publish_clock(&clock, 1_050_000_000);
        });
        run_pulled(set, Some(HANG_LIMIT))
    });
    assert_eq!(report.reason, safe::HYPHA_RUN_REASON_STOPPED, "the clock did not wake the run");
    // The stop lands after the first step; the catch-up steps of its turn may still run.
    assert!(cycle.steps() >= 1);
}

#[test]
fn the_clock_outlives_a_node_and_a_new_node_keeps_its_reading() {
    let first = Bus::on_clock_topic("sim_keep", false);
    set_clock(5_000_000_000);
    let second = create(Some("1"), None).expect("a second node");
    assert_eq!(safe::clock_now_nanos(), 5_000_000_000, "the second node kept the clock");
    safe::node_destroy(&second);
    assert!(safe::clock_is_sim_time(), "the surviving node is still on simulated time");
    drop(first);
}

/// The wait outside any run that a node which rejoins a replay makes: true for a frame sent
/// after the watch opened, false when its limit passes with none.
#[test]
fn a_frame_watch_says_whether_a_frame_arrived() {
    let bus = Bus::new("frame_watch");
    let clock =
        FrameworkTopic { topic: "/clock", data_type: "rosgraph_msgs/Clock", md5: CLOCK_MD5 };
    let input = FrameworkInput::open(&bus.node, clock, 1).expect("an input");
    let publisher = clock_publisher(&bus);
    let mut watch = input.watch(&bus.node).expect("a watch");
    assert_eq!(watch.wait(std::time::Duration::ZERO), Ok(false), "nothing was sent");
    publish_clock(&publisher, 1_000_000_000);
    assert_eq!(watch.wait(HANG_LIMIT), Ok(true));
}

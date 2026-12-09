//! A run of a `WaitSet` that only has cycles to step: they run inside `waitset_next`, so no
//! item is handed out, and the run ends with the report this returns.

use std::time::Duration;

use hypha_node::safe::{self, HyphaWaitSet, HyphaWaitSetRunReport, Next};

/// Run `set` for at most `limit` and return the report of its run.
pub(crate) fn run_pulled(set: &HyphaWaitSet, limit: Option<Duration>) -> HyphaWaitSetRunReport {
    match safe::waitset_next(set, limit).expect("a run") {
        Next::End(report) => report,
        Next::Work(_) => panic!("an item, where only cycles are attached"),
    }
}

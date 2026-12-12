//! A run of a `WaitSet` that has only cycles whose steps do nothing: each step is an item of
//! the run, which this serves with no work and counts.

use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use hypha_node::safe::{self, HyphaWaitSet, HyphaWaitSetRunReport, Next, WorkKind};

/// Run `set` for at most `limit`, giving back each step at once and counting it in `steps`;
/// the report of the run.
pub(crate) fn run_pulled(
    set: &HyphaWaitSet,
    limit: Option<Duration>,
    steps: &AtomicUsize,
) -> HyphaWaitSetRunReport {
    loop {
        match safe::waitset_next(set, limit).expect("a run") {
            Next::End(report) => return report,
            Next::Work(work) => {
                assert!(matches!(work.kind(), WorkKind::Step { .. }), "only steps are attached");
                steps.fetch_add(1, Ordering::Relaxed);
                safe::waitset_done(set, work, Ok(())).expect("the step is given back");
            }
        }
    }
}

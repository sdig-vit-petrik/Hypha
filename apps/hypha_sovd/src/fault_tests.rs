use super::*;

fn at(since_boot_nanos: u64) -> Stamp {
    Stamp { boot: 1, since_boot_nanos, utc_nanos: 0 }
}

fn failing(code: &str, severity: Severity, message: &str) -> Failing {
    Failing {
        code: code.into(),
        name: format!("name of {code}"),
        severity,
        message: message.into(),
    }
}

fn kinds(changes: &[Change]) -> Vec<(&'static str, String)> {
    changes
        .iter()
        .map(|change| match change {
            Change::Confirmed(r) => ("confirmed", r.code.clone()),
            Change::Passed(r) => ("passed", r.code.clone()),
            Change::Cleared(r) => ("cleared", r.code.clone()),
        })
        .collect()
}

#[test]
fn a_fault_is_stored_after_two_failing_reports_in_a_row() {
    let mut faults = Faults::default();
    let fix = failing("CHECK:gnss/fix", Severity::Error, "3 satellites");
    assert!(faults.report("gnss", std::slice::from_ref(&fix), at(1)).is_empty());
    assert!(faults.is_pending("gnss", "CHECK:gnss/fix"));
    let changes = faults.report("gnss", std::slice::from_ref(&fix), at(2));
    assert_eq!(kinds(&changes), [("confirmed", "CHECK:gnss/fix".into())]);
    let record = faults.records().next().cloned();
    let record = record.as_ref();
    assert_eq!(record.map(|r| (r.active, r.count, r.first, r.last)), Some((true, 1, at(2), at(2))));
    assert_eq!(record.map(|r| r.message.as_str()), Some("3 satellites"));
}

#[test]
fn one_failing_report_between_passes_stores_nothing() {
    let mut faults = Faults::default();
    let fix = failing("CHECK:gnss/fix", Severity::Error, "");
    for step in 0..6 {
        let now = if step % 2 == 0 { vec![fix.clone()] } else { Vec::new() };
        assert!(faults.report("gnss", &now, at(step)).is_empty());
    }
    assert_eq!(faults.records().count(), 0);
}

#[test]
fn a_stored_fault_stays_after_it_passes_and_counts_each_return() {
    let mut faults = Faults::default();
    let fix = [failing("CHECK:gnss/fix", Severity::Warn, "first")];
    faults.report("gnss", &fix, at(1));
    faults.report("gnss", &fix, at(2));
    let passed = faults.report("gnss", &[], at(3));
    assert_eq!(kinds(&passed), [("passed", "CHECK:gnss/fix".into())]);
    assert_eq!(faults.records().map(|r| (r.active, r.count)).next(), Some((false, 1)));
    let fix = [failing("CHECK:gnss/fix", Severity::Error, "again")];
    assert!(faults.report("gnss", &fix, at(4)).is_empty());
    let back = faults.report("gnss", &fix, at(5));
    assert_eq!(kinds(&back), [("confirmed", "CHECK:gnss/fix".into())]);
    let record = faults.records().next().cloned();
    let summary = record.map(|r| (r.count, r.severity, r.first, r.last, r.message));
    assert_eq!(summary, Some((2, Severity::Error, at(2), at(5), "again".into())));
}

#[test]
fn reports_of_one_app_leave_the_others_alone() {
    let mut faults = Faults::default();
    let dead = [failing("NODE_DEAD", Severity::Error, "")];
    faults.report("a", &dead, at(1));
    faults.report("b", &[], at(1));
    faults.report("a", &dead, at(2));
    assert!(faults.report("b", &[], at(2)).is_empty());
    assert_eq!(faults.records().map(|r| r.app.as_str()).collect::<Vec<_>>(), ["a"]);
}

#[test]
fn clear_removes_records_and_a_source_that_still_fails_is_stored_again() {
    let mut faults = Faults::default();
    let both = [failing("CHECK:x", Severity::Error, ""), failing("CHECK:y", Severity::Warn, "")];
    for step in 1..=2 {
        faults.report("a", &both, at(step));
        faults.report("b", &both, at(step));
    }
    assert_eq!(kinds(&faults.clear(Some("a"), Some("CHECK:x"))), [("cleared", "CHECK:x".into())]);
    assert_eq!(faults.clear(Some("a"), None).len(), 1);
    assert_eq!(faults.records().count(), 2);
    assert_eq!(faults.clear(None, None).len(), 2);
    assert!(faults.report("a", &both, at(3)).is_empty());
    assert_eq!(faults.report("a", &both, at(4)).len(), 2);
}

#[test]
fn a_full_memory_drops_the_oldest_inactive_record_and_counts_it() {
    let mut faults = Faults::default();
    for n in 0..CAPACITY {
        let source = [failing(&format!("CHECK:c{n}"), Severity::Warn, "")];
        faults.report(&format!("app{n}"), &source, at(1));
        faults.report(&format!("app{n}"), &source, at(2 + n as u64));
        faults.report(&format!("app{n}"), &[], at(3 + n as u64));
    }
    let source = [failing("CHECK:new", Severity::Error, "")];
    faults.report("late", &source, at(1000));
    let changes = faults.report("late", &source, at(1001));
    assert_eq!(
        kinds(&changes),
        [("cleared", "CHECK:c0".into()), ("confirmed", "CHECK:new".into())]
    );
    assert_eq!((faults.records().count(), faults.lost()), (CAPACITY, 1));
}

#[test]
fn a_full_memory_of_active_faults_stores_nothing_new() {
    let mut faults = Faults::default();
    let all: Vec<_> =
        (0..CAPACITY).map(|n| failing(&format!("CHECK:c{n}"), Severity::Warn, "")).collect();
    faults.report("a", &all, at(1));
    faults.report("a", &all, at(2));
    let mut more = all.clone();
    more.push(failing("CHECK:extra", Severity::Error, ""));
    faults.report("a", &more, at(3));
    assert!(faults.report("a", &more, at(4)).is_empty());
    assert_eq!((faults.records().count(), faults.lost()), (CAPACITY, 1));
}

#[test]
fn restored_records_start_inactive_and_return_with_their_count() {
    let mut faults = Faults::default();
    let fix = [failing("CHECK:gnss/fix", Severity::Error, "")];
    faults.report("gnss", &fix, at(1));
    faults.report("gnss", &fix, at(2));
    let mut restored = Faults::restore(faults.records().cloned().collect(), 3);
    assert_eq!(restored.records().map(|r| r.active).next(), Some(false));
    restored.report("gnss", &fix, at(10));
    restored.report("gnss", &fix, at(11));
    assert_eq!(restored.records().map(|r| r.count).next(), Some(2));
    assert_eq!(restored.lost(), 3);
}

#[test]
fn only_a_pass_may_wait_to_be_written() {
    let record = Record {
        app: String::new(),
        code: String::new(),
        name: String::new(),
        severity: Severity::Warn,
        active: false,
        count: 0,
        first: Stamp::default(),
        last: Stamp::default(),
        message: String::new(),
    };
    assert!(Change::Confirmed(record.clone()).is_urgent());
    assert!(Change::Cleared(record.clone()).is_urgent());
    assert!(!Change::Passed(record).is_urgent());
}

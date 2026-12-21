//! The fault engine: which failing sources become stored faults, and what a technician clears.
//!
//! It reads no clock and no file. Each call is one report of an app, stamped by the caller,
//! so its tests are tables with no waiting (#64).

use std::collections::BTreeMap;

/// Failing reports in a row before a fault is stored. Nodes report once a second.
pub const STORE_AFTER: u32 = 2;
/// The records the memory holds.
pub const CAPACITY: usize = 256;

/// How bad a fault is, in the order of SOVD's severity (`1` warn, `2` error).
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub enum Severity {
    /// Needs attention soon.
    Warn = 1,
    /// The app cannot do its work.
    Error = 2,
}

/// When something happened: the host's boot, the time since that boot, and UTC as the host had
/// it. UTC can be wrong before the host's time is set; boot and time since boot order records.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Stamp {
    /// The boot number, counted by the fault memory.
    pub boot: u32,
    /// Nanoseconds since that boot.
    pub since_boot_nanos: u64,
    /// Nanoseconds since the Unix epoch, as the host's clock read.
    pub utc_nanos: i64,
}

impl Stamp {
    fn order(self) -> (u32, u64) {
        (self.boot, self.since_boot_nanos)
    }
}

/// One source of an app that fails in a report.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Failing {
    /// The fault code: `CHECK:<name>`, `INPUT_STALE:<topic>`, `NODE_DEAD` and so on.
    pub code: String,
    /// What is checked, in the technician's words.
    pub name: String,
    /// How bad it is.
    pub severity: Severity,
    /// What is wrong now.
    pub message: String,
}

/// A stored fault.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Record {
    /// The app that has it.
    pub app: String,
    /// Its code.
    pub code: String,
    /// What is checked.
    pub name: String,
    /// The worst severity seen since it was stored.
    pub severity: Severity,
    /// Whether the source fails now.
    pub active: bool,
    /// Times it became active since the last clear.
    pub count: u32,
    /// When it was first stored.
    pub first: Stamp,
    /// The last failing report.
    pub last: Stamp,
    /// The message of the last failing report.
    pub message: String,
}

/// What happened to a fault, for the fault stream.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    /// It was stored, or failed again after it had passed.
    Confirmed(Record),
    /// It passed. The record stays until it is cleared.
    Passed(Record),
    /// A technician cleared it, or a full memory dropped it.
    Cleared(Record),
}

impl Change {
    /// Whether the memory must be written at once: a new or returning fault, and a clear.
    /// A pass only changes counts, which may wait.
    #[must_use]
    pub fn is_urgent(&self) -> bool {
        !matches!(self, Change::Passed(_))
    }
}

/// The faults of every app, stored and pending.
#[derive(Debug, Default)]
pub struct Faults {
    records: BTreeMap<(String, String), Record>,
    /// Failing reports in a row of each source that is not stored and active yet.
    pending: BTreeMap<(String, String), u32>,
    /// Records dropped because the memory was full.
    lost: u64,
}

impl Faults {
    /// The engine over `records` read back from the memory, all of them inactive until a
    /// report says otherwise, and `lost` as counted before.
    #[must_use]
    pub fn restore(records: Vec<Record>, lost: u64) -> Self {
        let records = records
            .into_iter()
            .map(|record| {
                ((record.app.clone(), record.code.clone()), Record { active: false, ..record })
            })
            .collect();
        Self { records, pending: BTreeMap::new(), lost }
    }

    /// One report of `app` at `at`: `failing` holds every source of the app that fails now;
    /// the others pass.
    pub fn report(&mut self, app: &str, failing: &[Failing], at: Stamp) -> Vec<Change> {
        let mut changes = Vec::new();
        for source in failing {
            let key = (app.to_owned(), source.code.clone());
            if let Some(record) = self.records.get_mut(&key).filter(|record| record.active) {
                record.last = at;
                record.message.clone_from(&source.message);
                record.severity = record.severity.max(source.severity);
                continue;
            }
            let in_row = self.pending.entry(key.clone()).or_insert(0);
            *in_row += 1;
            if *in_row < STORE_AFTER {
                continue;
            }
            self.pending.remove(&key);
            changes.extend(self.store(key, source, at));
        }
        let passed: Vec<_> = self
            .records
            .iter()
            .filter(|((owner, code), record)| {
                owner == app && record.active && !failing.iter().any(|f| f.code == *code)
            })
            .map(|(key, _)| key.clone())
            .collect();
        for key in passed {
            if let Some(record) = self.records.get_mut(&key) {
                record.active = false;
                changes.push(Change::Passed(record.clone()));
            }
        }
        self.pending
            .retain(|(owner, code), _| owner != app || failing.iter().any(|f| f.code == *code));
        changes
    }

    /// Store `source` of `app` at once, with no second report: for a fault of the server's
    /// own, such as a fault memory that could not be read.
    pub fn confirm(&mut self, app: &str, source: &Failing, at: Stamp) -> Vec<Change> {
        self.store((app.to_owned(), source.code.clone()), source, at)
    }

    /// Store `source` as active, or make its record active again; make room when full.
    fn store(&mut self, key: (String, String), source: &Failing, at: Stamp) -> Vec<Change> {
        let mut changes = Vec::new();
        if !self.records.contains_key(&key) && self.records.len() >= CAPACITY {
            let oldest = self
                .records
                .iter()
                .filter(|(_, record)| !record.active)
                .min_by_key(|(_, record)| record.last.order())
                .map(|(key, _)| key.clone());
            self.lost += 1;
            match oldest.and_then(|oldest| self.records.remove(&oldest)) {
                Some(dropped) => changes.push(Change::Cleared(dropped)),
                None => return changes,
            }
        }
        let record = self.records.entry(key.clone()).or_insert_with(|| Record {
            app: key.0,
            code: key.1,
            name: source.name.clone(),
            severity: source.severity,
            active: false,
            count: 0,
            first: at,
            last: at,
            message: String::new(),
        });
        record.active = true;
        record.count = record.count.saturating_add(1);
        record.last = at;
        record.name.clone_from(&source.name);
        record.severity = record.severity.max(source.severity);
        record.message.clone_from(&source.message);
        changes.push(Change::Confirmed(record.clone()));
        changes
    }

    /// Clear the records of `app`, or of every app, and with `code` only that one. A source
    /// that still fails is stored again after [`STORE_AFTER`] reports.
    pub fn clear(&mut self, app: Option<&str>, code: Option<&str>) -> Vec<Change> {
        let chosen = |(owner, own_code): &(String, String)| {
            app.is_none_or(|app| app == owner) && code.is_none_or(|code| code == own_code)
        };
        let keys: Vec<_> = self.records.keys().filter(|key| chosen(key)).cloned().collect();
        self.pending.retain(|key, _| !chosen(key));
        keys.into_iter().filter_map(|key| self.records.remove(&key)).map(Change::Cleared).collect()
    }

    /// Every stored record, by app and code.
    pub fn records(&self) -> impl Iterator<Item = &Record> {
        self.records.values()
    }

    /// Whether `app` has a source that fails but is not stored yet.
    #[must_use]
    pub fn is_pending(&self, app: &str, code: &str) -> bool {
        self.pending.contains_key(&(app.to_owned(), code.to_owned()))
    }

    /// Records dropped because the memory was full, since the memory was made.
    #[must_use]
    pub fn lost(&self) -> u64 {
        self.lost
    }
}

#[cfg(test)]
#[path = "fault_tests.rs"]
mod tests;

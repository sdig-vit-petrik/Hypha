//! What a binding reports of its held value, plus headless step-test state helpers.

#[cfg(feature = "testing")]
use std::sync::Arc;

use super::{BindingCapture, InputVerdict};
#[cfg(feature = "testing")]
use super::{CycleHistory, HistorySample};

/// The facts of one binding's held report.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct HeldReport {
    /// Samples the source had accepted at the capture. Wraps.
    pub received_total: u64,
    /// Sequence of the held sample, when one exists.
    pub held_sequence: Option<u64>,
}

/// The held report of `capture`.
#[must_use]
pub fn held_report(capture: &BindingCapture) -> HeldReport {
    HeldReport {
        received_total: capture.received_total(),
        held_sequence: capture.held().map(|sample| sample.sequence),
    }
}

impl BindingCapture {
    /// Mark this capture stale unconditionally (for headless step tests, even with no silence limit).
    pub(crate) fn force_stale(&mut self) {
        self.verdict = InputVerdict::Stale;
        self.stale = true;
        self.samples.clear();
        if let Some(supervision) = self.supervision.as_mut() {
            supervision.set_stale(true);
        }
    }
}

/// The direct state controls of the headless step harness (the `testing` feature).
#[cfg(feature = "testing")]
impl BindingCapture {
    /// Update the capture preview to usable with an optional held sample before the next step.
    pub(crate) fn preview_usable(&mut self, held: Option<Arc<HistorySample>>) {
        self.verdict = InputVerdict::Usable;
        self.stale = false;
        self.age_nanos = 0;
        if let Some(sample) = held {
            self.held = Some(sample);
        }
        if let Some(supervision) = self.supervision.as_mut() {
            supervision.set_stale(false);
        }
    }

    /// Discard any uncaptured samples in `history` at or after this binding's cursor.
    pub(crate) fn discard_pending(&self, history: &mut CycleHistory) {
        history.discard_from(self.cursor);
    }

    /// Advance this binding's cursor past all currently retained samples in `history`.
    pub(crate) fn skip_all_pending(&mut self, history: &CycleHistory) {
        self.cursor = history.high_water_next();
    }
}

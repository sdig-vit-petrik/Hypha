//! What a binding reports of its held value.

use super::BindingCapture;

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

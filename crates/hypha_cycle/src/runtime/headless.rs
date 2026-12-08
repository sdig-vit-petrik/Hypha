//! Headless step-test controls on [`CycleRuntime`].

use std::sync::Arc;

use super::{BindingCapture, CycleError, CycleRuntime, Supervision, SupervisionLimits};

impl CycleRuntime {
    /// Update a binding's silence limit in place (for headless step tests).
    ///
    /// # Errors
    /// Returns `CycleError::InvalidArgument` if `index` names no binding.
    pub fn set_binding_silence(
        &mut self,
        index: usize,
        silence_nanos: u64,
    ) -> Result<(), CycleError> {
        let slot = self.bindings.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        slot.options.silence_nanos = silence_nanos;
        slot.forced_stale = false;
        let capture = self.captures.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        if let Some(supervision) = capture.supervision_mut() {
            supervision.set_silence_limit(silence_nanos);
        } else if silence_nanos != 0 {
            capture.set_supervision(Some(Supervision::new(SupervisionLimits {
                silence_nanos,
                stagnation_nanos: 0,
            })));
        }
        Ok(())
    }

    /// Force a binding stale unconditionally, discarding uncaptured queued samples.
    ///
    /// # Errors
    /// Returns `CycleError::InvalidArgument` if `index` names no binding.
    pub fn force_binding_stale(&mut self, index: usize) -> Result<(), CycleError> {
        let slot = self.bindings.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        slot.forced_stale = true;
        let capture = self.captures.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        if let Some(history) = slot.history.as_ref() {
            capture.skip_all_pending(&crate::locked(history));
        }
        if capture.supervision_mut().is_none() {
            capture.set_supervision(Some(Supervision::new(SupervisionLimits {
                silence_nanos: slot.options.silence_nanos,
                stagnation_nanos: 0,
            })));
        }
        capture.force_stale();
        Ok(())
    }

    /// Force or clear the stagnant fault of a binding directly (for headless step tests).
    ///
    /// # Errors
    /// Returns `CycleError::InvalidArgument` if `index` names no binding.
    pub fn set_binding_stagnant(&mut self, index: usize, stagnant: bool) -> Result<(), CycleError> {
        let silence_nanos =
            self.bindings.get(index).ok_or(CycleError::InvalidArgument)?.options.silence_nanos;
        let capture = self.captures.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        if capture.supervision_mut().is_none() {
            capture.set_supervision(Some(Supervision::new(SupervisionLimits {
                silence_nanos,
                stagnation_nanos: 0,
            })));
        }
        if let Some(supervision) = capture.supervision_mut() {
            supervision.set_forced_stagnant(stagnant);
        }
        Ok(())
    }

    /// Reset a binding and its history back to `NeverArrived` with zero counters.
    ///
    /// # Errors
    /// Returns `CycleError::InvalidArgument` if `index` names no binding.
    pub fn reset_binding(&mut self, index: usize) -> Result<(), CycleError> {
        let slot = self.bindings.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        slot.options.silence_nanos = 0;
        slot.forced_stale = false;
        let fresh = if let Some(history) = slot.history.as_ref() {
            let mut guard = crate::locked(history);
            guard.reset();
            BindingCapture::new(&guard, slot.options.mode, slot.options.max_samples_per_iteration)
        } else {
            BindingCapture::absent(slot.options.mode, slot.options.max_samples_per_iteration)
        }
        .ok_or(CycleError::InvalidArgument)?;
        if let Some(capture) = self.captures.get_mut(index) {
            *capture = fresh;
        }
        Ok(())
    }

    /// Preview a binding as usable before the next step captures its queued sample.
    ///
    /// # Errors
    /// Returns `CycleError::InvalidArgument` if `index` names no binding.
    pub fn preview_binding_usable(
        &mut self,
        index: usize,
        held: Option<Arc<crate::HistorySample>>,
    ) -> Result<(), CycleError> {
        let slot = self.bindings.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        slot.forced_stale = false;
        let capture = self.captures.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        capture.preview_usable(held);
        Ok(())
    }

    /// Drop uncaptured samples in a binding's history (used when replacing a queued batch).
    ///
    /// # Errors
    /// Returns `CycleError::InvalidArgument` if `index` names no binding.
    pub fn discard_pending_arrivals(&mut self, index: usize) -> Result<(), CycleError> {
        let slot = self.bindings.get(index).ok_or(CycleError::InvalidArgument)?;
        let capture = self.captures.get(index).ok_or(CycleError::InvalidArgument)?;
        if let Some(history) = slot.history.as_ref() {
            capture.discard_pending(&mut crate::locked(history));
        }
        Ok(())
    }

    /// Advance a binding's cursor past currently retained samples without dropping them from
    /// history (so an empty queued delivery still carries its `newest_sent_at` timestamp).
    ///
    /// # Errors
    /// Returns `CycleError::InvalidArgument` if `index` names no binding.
    pub fn skip_pending_arrivals(&mut self, index: usize) -> Result<(), CycleError> {
        let slot = self.bindings.get(index).ok_or(CycleError::InvalidArgument)?;
        let capture = self.captures.get_mut(index).ok_or(CycleError::InvalidArgument)?;
        if let Some(history) = slot.history.as_ref() {
            capture.skip_all_pending(&crate::locked(history));
        }
        Ok(())
    }
}

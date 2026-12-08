//! The output limits of one step: which messages a step may stage.

use super::{OutputBinding, STATUS_INVALID_ARGUMENT, STATUS_RESOURCE_LIMIT, STATUS_TOO_LARGE};

/// The output limits of one step, which admits each message as the step stages it.
///
/// A message over its output's count gets `STATUS_RESOURCE_LIMIT`, one over its
/// payload limit `STATUS_TOO_LARGE`, and an unknown output `STATUS_INVALID_ARGUMENT`.
pub struct EmissionBudget<'a> {
    outputs: &'a [OutputBinding],
    counts: &'a mut [u32],
}

impl<'a> EmissionBudget<'a> {
    /// A budget with every count at zero.
    pub(super) fn new(outputs: &'a [OutputBinding], counts: &'a mut Vec<u32>) -> Self {
        Self::reset(outputs, counts);
        Self { outputs, counts }
    }

    /// Size `counts` to `outputs` and zero them: the start of a step.
    pub(super) fn reset(outputs: &[OutputBinding], counts: &mut Vec<u32>) {
        counts.resize(outputs.len(), 0);
        counts.fill(0);
    }

    /// The budget of a step already begun, with the counts it has: a step the driver
    /// resumes after earlier messages. `counts` is the list [`EmissionBudget::new`] sized.
    pub(super) fn resume(outputs: &'a [OutputBinding], counts: &'a mut [u32]) -> Self {
        Self { outputs, counts }
    }

    /// Count one message of `len` payload bytes on `output`.
    ///
    /// # Errors
    /// The status code of the limit the message breaks, as documented on the type.
    pub fn admit(&mut self, output: u32, len: usize) -> Result<(), i32> {
        let index = crate::widen(output);
        let limits = self.outputs.get(index).ok_or(STATUS_INVALID_ARGUMENT)?;
        let count = self.counts.get_mut(index).ok_or(STATUS_INVALID_ARGUMENT)?;
        if *count >= limits.max_messages_per_iteration {
            return Err(STATUS_RESOURCE_LIMIT);
        }
        if len > limits.max_payload_bytes {
            return Err(STATUS_TOO_LARGE);
        }
        *count = count.checked_add(1).ok_or(STATUS_RESOURCE_LIMIT)?;
        Ok(())
    }

    /// Give back the count of one message of `output` that [`EmissionBudget::admit`]
    /// admitted and the step will not send.
    pub fn refund(&mut self, output: u32) {
        let count = Some(crate::widen(output)).and_then(|index| self.counts.get_mut(index));
        if let Some(count) = count {
            *count = count.saturating_sub(1);
        }
    }
}

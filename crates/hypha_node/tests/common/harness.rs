//! One headless step in one call: begin it, run the caller's work on its views, end it.

use hypha_node::safe::{EmissionView, Error, HyphaStepCycle, ImageView};

/// A step of a headless cycle that the test runs in one closure.
pub(crate) trait StepOnce {
    /// Run one step at `now_nanos`: `body` gets the views and the deadline flag. Its answer
    /// changes nothing, as the headless cycle keeps what a step sent either way. Returns the
    /// refusal to begin, or the failure the step latched.
    fn step(
        &mut self,
        now_nanos: i64,
        body: impl FnOnce(&ImageView<'_>, &mut EmissionView<'_, '_>, bool) -> bool,
    ) -> Result<(), Error>;
}

impl StepOnce for HyphaStepCycle {
    fn step(
        &mut self,
        now_nanos: i64,
        body: impl FnOnce(&ImageView<'_>, &mut EmissionView<'_, '_>, bool) -> bool,
    ) -> Result<(), Error> {
        let at_deadline = self.begin(now_nanos)?;
        let _ = self.access(|image, emission| body(image, emission, at_deadline));
        self.end()
    }
}

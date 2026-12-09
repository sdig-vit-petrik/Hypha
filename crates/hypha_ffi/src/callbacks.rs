//! The C step callback of a cycle, with the caller's context and the function that releases
//! it, owned by `hypha_node` through its handler trait.
//!
//! Its drop calls `release` once, after no callback can run again. A refused create builds
//! none, so the caller keeps its context.

use std::os::raw::c_void;
use std::sync::Arc;

use crate::cycle::{HyphaCycle, OwnedHandle};
use hypha_node::safe::CallbackAction;
use hypha_node::safe::{
    CycleId, CycleSnapshots, CycleStepHandler, EmissionView, HyphaWaitSet, ImageView,
};
use hypha_node::waitset::{HyphaCallbackResult, HyphaContextRelease};
use hypha_node::{HyphaCycleEmission, HyphaCycleImage, HyphaCycleStep, HyphaCycleTime};

/// A caller's context and the function that releases it, once, on drop.
struct CallerContext {
    pointer: *mut c_void,
    release: HyphaContextRelease,
}

// SAFETY: by the caller's contract the context may be used from the thread that runs
// the `WaitSet`, one at a time; it is never dereferenced here.
unsafe impl Send for CallerContext {}

impl Drop for CallerContext {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            release(self.pointer);
        }
    }
}

/// The step callback of a C cycle, and the cycle's C handle. The fields drop in order:
/// the release of the context first, then the handle.
pub(crate) struct CStep {
    function: extern "C" fn(
        *const HyphaCycleImage,
        *const HyphaCycleTime,
        *mut HyphaCycleEmission,
        *mut c_void,
    ) -> HyphaCallbackResult,
    context: CallerContext,
    /// Freed by its drop, after the release; nothing reads it here.
    #[expect(dead_code, reason = "held for its drop, which frees the cycle's handle")]
    handle: OwnedHandle,
}

impl CStep {
    /// The owner of `step` and `context`, or `None` without a step. Called once the
    /// create can no longer fail; writes the new cycle's handle to `handle`.
    pub(crate) fn adopter(
        step: HyphaCycleStep,
        context: *mut c_void,
        release: HyphaContextRelease,
        waitset: *const HyphaWaitSet,
        handle: &mut *mut HyphaCycle,
    ) -> Option<impl FnOnce(CycleId, &Arc<CycleSnapshots>) -> Box<dyn CycleStepHandler> + '_> {
        let function = step?;
        Some(move |id: CycleId, snapshots: &Arc<CycleSnapshots>| -> Box<dyn CycleStepHandler> {
            let owned = OwnedHandle::new(waitset, id, snapshots);
            *handle = owned.as_ptr();
            let context = CallerContext { pointer: context, release };
            Box::new(Self { function, context, handle: owned })
        })
    }
}

impl CycleStepHandler for CStep {
    /// The C callback sees the views behind its opaque pointers, valid for the call.
    fn step(
        &mut self,
        image: &ImageView<'_>,
        time: &HyphaCycleTime,
        emission: &mut EmissionView<'_, '_>,
    ) -> CallbackAction {
        let image = std::ptr::from_ref(image).cast::<HyphaCycleImage>();
        let emission = std::ptr::from_mut(emission).cast::<HyphaCycleEmission>();
        let time = std::ptr::from_ref(time);
        CallbackAction::of_step((self.function)(image, time, emission, self.context.pointer))
    }
}

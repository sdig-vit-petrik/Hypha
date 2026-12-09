//! Shared input history and cycle execution across the C ABI.

pub mod image;
pub mod input_supervision;
pub mod registration;
pub mod source;
pub(crate) use source::DrainClock;
pub mod state;
pub mod step_cycle;
pub mod tick;
pub mod types;

pub use image::{
    EmissionView, ImageView, emission_commit, emission_lend, emission_reserve, emission_return,
    emission_send, emission_set_deadline, image_alive, image_binding, image_held,
    image_reject_sample, image_sample,
};
pub use input_supervision::{
    HyphaInputSupervisionRequest, HyphaInputSupervisionResult, cycle_bind_input_supervision,
};
pub use registration::{
    cycle_bind_input, cycle_bind_output, cycle_commit, cycle_create, cycle_destroy,
    cycle_set_class_based, cycle_set_trigger, cycle_snapshots,
};
pub use source::{
    HyphaInputSource, input_source_create, input_source_destroy, input_source_in_place,
};
pub use types::{
    HYPHA_CYCLE_VERDICT_NEVER_ARRIVED, HYPHA_CYCLE_VERDICT_STALE, HYPHA_CYCLE_VERDICT_USABLE,
    HYPHA_DEFAULT_ARRIVALS_PER_STEP, HYPHA_FAULT_STAGNANT, HYPHA_FAULT_STALE,
    HyphaClockDriverOptions, HyphaCycleBindingHealth, HyphaCycleBindingOptions,
    HyphaCycleBindingReport, HyphaCycleBindingView, HyphaCycleHealth, HyphaCycleHeldReport,
    HyphaCycleInputMode, HyphaCycleSampleView, HyphaCycleTime, HyphaStep, HyphaSupervisionLimits,
    HyphaSupervisionReport,
};

pub(crate) use source::CycleInputSource;
pub(crate) use source::{check_input_publishers, drain_inputs};
pub use state::{Cycle, DriverSetup};
pub use state::{
    CycleId, CycleSnapshots, cycle_binding, cycle_expect_participant, cycle_health,
    cycle_set_clock_driver,
};
pub(crate) use state::{CycleList, InputCounts};
pub use step_cycle::{HyphaStepCycle, StepInputSpec, StepOutputSpec, step_cycle_create};
pub use tick::{StepStart, cycle_step_access, cycle_step_close, cycle_step_open, cycle_tick};
pub(crate) use tick::{report_time_base, step_begin, step_end};
pub(crate) use types::StepCall;

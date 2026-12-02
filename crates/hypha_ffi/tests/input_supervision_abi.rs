//! Input supervision across the C ABI: declaration checks and the image report.
#![expect(
    clippy::arithmetic_side_effects,
    clippy::expect_used,
    clippy::too_many_lines,
    clippy::indexing_slicing,
    reason = "a failing test stops with its message"
)]

mod common;
use crate::common::c_text;
use crate::common::create_node_with_file;
use crate::common::cycle::run;
use crate::common::replay::{
    create_pubsub as create_pubsub_deep, create_waitset, send_payload as send_sample,
};
use crate::common::supervision::bind;
use crate::common::unique;

use std::ffi::c_void;
use std::path::Path;
use std::ptr;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Mutex, MutexGuard, PoisonError};

use hypha_ffi::waitset::*;
use hypha_ffi::*;

static SERIAL: Mutex<()> = Mutex::new(());

const SILENCE_NANOS: i64 = 100_000_000;
const STAGNATION_NANOS: i64 = 300_000_000;
const SLICE_NANOS: i64 = 10_000_000;
const MAX_SLICES: usize = 300;

/// A publisher and a subscriber four deep on `topic`.
unsafe fn create_pubsub(
    node: *mut HyphaNode,
    topic: &str,
) -> (*mut HyphaPublisher, *mut HyphaSubscriber) {
    // SAFETY: `node` is live, as the caller promises.
    unsafe { create_pubsub_deep(node, topic, 4) }
}

struct SimulatedNode {
    node: *mut HyphaNode,
    _serial: MutexGuard<'static, ()>,
}

impl SimulatedNode {
    fn with_parameters(label: &str, start_nanos: i64, parameters: Option<&Path>) -> Self {
        let serial = SERIAL.lock().unwrap_or_else(PoisonError::into_inner);
        let node = create_node_with_file(&unique(label), parameters);
        assert_eq!(hypha_clock_enable_sim_time(0), HyphaStatus::Ok as i32);
        let simulated = Self { node, _serial: serial };
        assert_eq!(hypha_clock_set_sim_time(start_nanos), HyphaStatus::Ok as i32);
        simulated
    }
}

impl Drop for SimulatedNode {
    fn drop(&mut self) {
        unsafe {
            assert_eq!(hypha_clock_disable_sim_time(), HyphaStatus::Ok as i32);
            hypha_node_destroy(self.node);
        }
    }
}

/// Advances simulated time one slice at a time and runs the `WaitSet` for it.
struct SimDriver {
    waitset: *mut HyphaWaitSet,
    now: i64,
}

impl SimDriver {
    fn slice(&mut self) {
        self.now += SLICE_NANOS;
        assert_eq!(hypha_clock_set_sim_time(self.now), HyphaStatus::Ok as i32);
        // SAFETY: the driver's `WaitSet` is live.
        unsafe { run(self.waitset, 10_000_000) };
    }
}

/// One image report as read by the step callback.
#[derive(Clone, Copy, Default)]
struct Tick {
    callback_start_nanos: i64,
    received_total: u64,
    report_status: i32,
    report: HyphaSupervisionReport,
    null_image_status: i32,
    unknown_binding_status: i32,
    null_out_status: i32,
    null_alive_status: i32,
    unknown_alive_status: i32,
    null_ignore_status: i32,
    unknown_ignore_status: i32,
}

/// Every refused image call of one tick must report `InvalidArgument`.
fn assert_refused_image_calls(tick: &Tick) {
    let refused = [
        tick.null_image_status,
        tick.unknown_binding_status,
        tick.null_out_status,
        tick.null_alive_status,
        tick.unknown_alive_status,
        tick.null_ignore_status,
        tick.unknown_ignore_status,
    ];
    for status in refused {
        assert_eq!(status, HyphaStatus::InvalidArgument as i32);
    }
}

/// Step inputs and recorded ticks. The test thread sets the flags between slices.
#[derive(Default)]
struct Context {
    ticks: Mutex<Vec<Tick>>,
    publish_alive: AtomicBool,
    alive_value: AtomicU64,
    /// Set by the test; the step applies it once and clears it.
    ignore: AtomicBool,
    /// Set by the test; the step clears the override once and clears the flag.
    restore: AtomicBool,
}

/// Reports the supervision of binding 0 and applies the flagged updates first.
extern "C" fn supervision_step(
    image: *const HyphaCycleImage,
    time: *const HyphaCycleTime,
    _emission: *mut HyphaCycleEmission,
    context: *mut c_void,
) -> HyphaCallbackResult {
    let ctx = unsafe { &*context.cast::<Context>() };
    if ctx.publish_alive.load(Ordering::SeqCst) {
        let value = ctx.alive_value.load(Ordering::SeqCst);
        assert_eq!(unsafe { hypha_cycle_image_alive(image, 0, value) }, HyphaStatus::Ok);
    }
    if ctx.ignore.swap(false, Ordering::SeqCst) {
        assert_eq!(unsafe { hypha_cycle_image_set_ignored(image, 0, 1) }, HyphaStatus::Ok);
    }
    if ctx.restore.swap(false, Ordering::SeqCst) {
        assert_eq!(unsafe { hypha_cycle_image_set_ignored(image, 0, 0) }, HyphaStatus::Ok);
    }

    let mut binding = HyphaCycleBindingView::default();
    let mut tick =
        Tick { callback_start_nanos: unsafe { (*time).callback_start_nanos }, ..Tick::default() };
    let mut scratch = HyphaCycleBindingView::default();
    tick.null_image_status =
        unsafe { hypha_cycle_image_binding(ptr::null(), 0, &raw mut scratch) } as i32;
    tick.report_status = unsafe { hypha_cycle_image_binding(image, 0, &raw mut binding) } as i32;
    tick.received_total = binding.held.received_total;
    tick.report = binding.supervision;
    tick.unknown_binding_status =
        unsafe { hypha_cycle_image_binding(image, 99, &raw mut scratch) } as i32;
    tick.null_out_status = unsafe { hypha_cycle_image_binding(image, 0, ptr::null_mut()) } as i32;
    tick.null_alive_status = unsafe { hypha_cycle_image_alive(ptr::null(), 0, 0) } as i32;
    tick.unknown_alive_status = unsafe { hypha_cycle_image_alive(image, 99, 0) } as i32;
    tick.null_ignore_status = unsafe { hypha_cycle_image_set_ignored(ptr::null(), 0, 1) } as i32;
    tick.unknown_ignore_status = unsafe { hypha_cycle_image_set_ignored(image, 99, 1) } as i32;
    if let Ok(mut ticks) = ctx.ticks.lock() {
        ticks.push(tick);
    }
    HyphaCallbackResult { action: HYPHA_ACTION_CONTINUE, status: 0 }
}

fn recorded_ticks(context: &Context) -> Vec<Tick> {
    context.ticks.lock().map_or_else(|_| Vec::new(), |ticks| ticks.clone())
}

unsafe fn create_supervised_cycle(
    waitset: *mut HyphaWaitSet,
    label: &str,
    context: *mut c_void,
) -> *mut HyphaCycle {
    let name = c_text(label);
    let mut cycle = ptr::null_mut();
    assert_eq!(
        unsafe {
            hypha_cycle_create(
                waitset,
                name.as_ptr(),
                name.as_bytes().len(),
                10_000_000,
                Some(supervision_step),
                context,
                None,
                &raw mut cycle,
            )
        },
        HyphaStatus::Ok
    );
    cycle
}

fn bind_options() -> HyphaCycleBindingOptions {
    HyphaCycleBindingOptions {
        mode: HyphaCycleInputMode::Latest as u32,
        max_samples_per_iteration: 1,
        optional: 0,
    }
}

/// A parameter file with one supervised input `speed`, whose table is `table`.
fn port_parameters(label: &str, table: &str) -> std::path::PathBuf {
    let dir = std::env::temp_dir().join(unique(label));
    std::fs::create_dir_all(&dir).expect("create fixture directory");
    let path = dir.join("params.toml");
    let text = format!("[ports.inputs.speed]\ntopic = \"/speed\"\n{table}\n");
    std::fs::write(&path, text).expect("write parameter fixture");
    path
}

const SPEED_TABLE: &str = "silence_ms = 100\nstagnation_ms = 300";
const BOTH_CHECKS: (bool, bool, bool) = (true, true, true);

/// Run slices until `done` holds. `before_slice` runs before each slice.
fn slices_until(
    driver: &mut SimDriver,
    context: &Context,
    mut before_slice: impl FnMut(),
    done: impl Fn(&[Tick]) -> bool,
) -> bool {
    for _ in 0..MAX_SLICES {
        if done(&recorded_ticks(context)) {
            return true;
        }
        before_slice();
        driver.slice();
    }
    done(&recorded_ticks(context))
}

#[path = "input_supervision_abi/image_report.rs"]
mod image_report;

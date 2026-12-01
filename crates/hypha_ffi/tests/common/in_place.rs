//! The rig of the in-place input tests: a node, a large-frame publisher and a cycle that
//! records what each step read, and whether the bytes were in the subscriber's slot.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

use crate::common::{c_text, create_node, unique};

use std::ffi::c_void;
use std::ptr;
use std::sync::Mutex;

use hypha_ffi::waitset::*;
use hypha_ffi::*;
use hypha_node::safe::input_source_in_place;

/// Large enough to be read in place (`PIN_MIN_BYTES` is 64 KiB).
pub(crate) const FRAME_BYTES: usize = 100_000;

/// What each step saw: per sample, its first byte and whether every byte equals it, and
/// how many samples the source read in place while the step ran.
#[derive(Default)]
pub(crate) struct Seen {
    pub(crate) steps: Mutex<Vec<Vec<(u8, bool)>>>,
    pub(crate) in_place_in_step: Mutex<Vec<usize>>,
    pub(crate) source: std::sync::atomic::AtomicPtr<HyphaInputSource>,
    pub(crate) latest: bool,
}

pub(crate) extern "C" fn record(
    image: *const HyphaCycleImage,
    _time: *const HyphaCycleTime,
    _emission: *mut HyphaCycleEmission,
    context: *mut c_void,
) -> HyphaCallbackResult {
    let seen = unsafe { &*context.cast::<Seen>() };
    let mut binding = HyphaCycleBindingView::default();
    assert_eq!(unsafe { hypha_cycle_image_binding(image, 0, &raw mut binding) }, HyphaStatus::Ok);
    let mut step = Vec::new();
    let mut view = HyphaCycleSampleView {
        payload: ptr::null(),
        payload_len: 0,
        transport_sent_nanos: 0,
        sequence: 0,
        publisher_id: 0,
        publisher_sequence: 0,
    };
    for index in 0..binding.health.capture.sample_count {
        assert_eq!(
            unsafe { hypha_cycle_image_sample(image, 0, index, &raw mut view) },
            HyphaStatus::Ok
        );
        let bytes = unsafe { std::slice::from_raw_parts(view.payload, view.payload_len) };
        let first = bytes.first().copied().unwrap_or(0);
        step.push((first, bytes.len() == FRAME_BYTES && bytes.iter().all(|byte| *byte == first)));
    }
    if seen.latest && unsafe { hypha_cycle_image_held(image, 0, &raw mut view) } == HyphaStatus::Ok
    {
        let bytes = unsafe { std::slice::from_raw_parts(view.payload, view.payload_len) };
        let first = bytes.first().copied().unwrap_or(0);
        step.push((first, bytes.len() == FRAME_BYTES && bytes.iter().all(|byte| *byte == first)));
    }
    if !step.is_empty() {
        seen.steps.lock().expect("seen").push(step);
        let source = seen.source.load(std::sync::atomic::Ordering::Acquire);
        let (in_place, _) = input_source_in_place(unsafe { &*source });
        seen.in_place_in_step.lock().expect("seen").push(in_place);
    }
    HyphaCallbackResult { action: HYPHA_ACTION_CONTINUE, status: 0 }
}

pub(crate) struct Rig {
    pub(crate) node: *mut HyphaNode,
    pub(crate) waitset: *mut HyphaWaitSet,
    pub(crate) publisher: *mut HyphaPublisher,
    pub(crate) source: *mut HyphaInputSource,
    pub(crate) cycle: *mut HyphaCycle,
    pub(crate) seen: Box<Seen>,
}

pub(crate) unsafe fn rig(mode: HyphaCycleInputMode) -> Rig {
    unsafe { rig_on(mode, create_node(&unique("in_place"))) }
}

/// A node on simulated time: in the lockstep with `lockstep`, else in an open-loop playback.
/// The environment is process-wide, so the caller holds `SERIAL`.
pub(crate) fn create_sim_node(lockstep: bool) -> *mut HyphaNode {
    hypha_testkit::set_env("HYPHA_USE_SIM_TIME", "1");
    if lockstep {
        hypha_testkit::set_env("HYPHA_ENABLE_LOCKSTEP", "1");
    } else {
        hypha_testkit::remove_env("HYPHA_ENABLE_LOCKSTEP");
    }
    let node = create_node(&unique("in_place_sim"));
    hypha_testkit::remove_env("HYPHA_USE_SIM_TIME");
    hypha_testkit::remove_env("HYPHA_ENABLE_LOCKSTEP");
    node
}

pub(crate) unsafe fn rig_on(mode: HyphaCycleInputMode, node: *mut HyphaNode) -> Rig {
    let mode_value = mode as u32;
    let mut waitset = ptr::null_mut();
    assert_eq!(unsafe { hypha_node_default_waitset(node, &raw mut waitset) }, HyphaStatus::Ok);
    let topic = c_text(&format!("/{}", unique("in_place_cloud")));
    let md5 = c_text("d9d213e8c146065ec958333c617eb1a6");
    let qos = crate::common::test_qos();
    let options = HyphaPublisherOptions { latch: 0, loaned_samples: 0, qos };
    let mut publisher = ptr::null_mut();
    let status = unsafe {
        hypha_publish_with_qos(
            node,
            topic.as_ptr(),
            topic.as_bytes().len(),
            c"std_msgs/Bytes".as_ptr(),
            "std_msgs/Bytes".len(),
            md5.as_ptr(),
            32,
            c"".as_ptr(),
            0,
            &raw const options,
            &raw mut publisher,
        )
    };
    assert_eq!(status, HyphaStatus::Ok);
    let options = HyphaSubscriberOptions { depth: 4, no_publisher_warning_after_nanos: 0, qos };
    let mut subscriber = ptr::null_mut();
    let status = unsafe {
        hypha_subscribe_typed(
            node,
            topic.as_ptr(),
            topic.as_bytes().len(),
            ptr::null(),
            0,
            md5.as_ptr(),
            32,
            ptr::null(),
            0,
            &raw const options,
            &raw mut subscriber,
        )
    };
    assert_eq!(status, HyphaStatus::Ok);
    let mut source = ptr::null_mut();
    assert_eq!(
        unsafe { hypha_input_source_create(waitset, subscriber, &raw mut source) },
        HyphaStatus::Ok
    );
    let seen = Box::new(Seen { latest: mode == HyphaCycleInputMode::Latest, ..Seen::default() });
    seen.source.store(source, std::sync::atomic::Ordering::Release);
    let name = c_text("in_place_cycle");
    let mut cycle = ptr::null_mut();
    let status = unsafe {
        hypha_cycle_create(
            waitset,
            name.as_ptr(),
            name.as_bytes().len(),
            10_000_000,
            Some(record),
            (&raw const *seen).cast_mut().cast(),
            None,
            &raw mut cycle,
        )
    };
    assert_eq!(status, HyphaStatus::Ok);
    let bind =
        HyphaCycleBindingOptions { mode: mode_value, max_samples_per_iteration: 4, optional: 0 };
    let mut index = 0_u32;
    assert_eq!(
        unsafe { hypha_cycle_bind_input(cycle, source, &raw const bind, &raw mut index) },
        HyphaStatus::Ok
    );
    assert_eq!(unsafe { hypha_cycle_commit(cycle) }, HyphaStatus::Ok);
    Rig { node, waitset, publisher, source, cycle, seen }
}

pub(crate) unsafe fn send(publisher: *mut HyphaPublisher, value: u8) {
    let mut loan = ptr::null_mut();
    let mut bytes = ptr::null_mut();
    let status = unsafe {
        hypha_publisher_loan_frame(publisher, FRAME_BYTES, &raw mut loan, &raw mut bytes)
    };
    assert_eq!(status, HyphaStatus::Ok);
    assert!(!bytes.is_null(), "a granted loan names its payload");
    unsafe { ptr::write_bytes(bytes, value, FRAME_BYTES) };
    assert_eq!(unsafe { hypha_loan_send(loan, -1) }, HyphaStatus::Ok);
}

pub(crate) fn run(waitset: *mut HyphaWaitSet, nanos: u64) {
    let mut report =
        HyphaWaitSetRunReport { reason: 0, status: 0, attachment: 0, slow_callbacks: 0 };
    let _ = unsafe { hypha_waitset_run(waitset, nanos, &raw mut report) };
}

impl Rig {
    pub(crate) fn in_place(&self) -> (usize, u64) {
        assert!(!self.source.is_null(), "the rig holds the input source it made");
        input_source_in_place(unsafe { &*self.source })
    }

    pub(crate) fn steps(&self) -> Vec<Vec<(u8, bool)>> {
        std::mem::take(&mut *self.seen.steps.lock().expect("seen"))
    }
}

impl Drop for Rig {
    fn drop(&mut self) {
        assert_eq!(unsafe { hypha_cycle_destroy(self.cycle) }, HyphaStatus::Ok);
        assert_eq!(unsafe { hypha_input_source_destroy(self.source) }, HyphaStatus::Ok);
        unsafe {
            hypha_publisher_destroy(self.publisher);
            hypha_node_destroy(self.node);
        }
    }
}

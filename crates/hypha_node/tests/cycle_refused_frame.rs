//! A frame the subscriber of a cycle input refuses (its header names another schema than
//! its stream) leaves the queue, is counted as a fault, and never reaches the history: the
//! step goes on, and the input has still not arrived. Both drains of a host step take it,
//! the one of `Latest` inputs only and the general one. The refusal itself is tested in
//! `tests/schema_mismatch_frame.rs`; this test needs a transport publisher to stamp the
//! wrong schema, which only this crate can make.
#![expect(clippy::expect_used, reason = "a failed setup is a test failure")]

use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hypha_core::port::TopicSpec;
#[cfg(not(target_os = "linux"))]
use hypha_iceoryx2::Iox2Transport as BackendTransport;
use hypha_node::cycle::HyphaCycleTime;
use hypha_node::safe::{
    self, CallbackAction, CycleSnapshots, CycleStepHandler, EmissionView,
    HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS, HyphaSubscriber, ImageView, QosRequest,
    SubscriberIdentity, SubscriberSettings, node_create, subscribe_typed, subscriber_metrics,
};
use hypha_node::{
    HYPHA_CYCLE_VERDICT_NEVER_ARRIVED, HyphaCycleBindingOptions, HyphaCycleInputMode,
};
#[cfg(target_os = "linux")]
use hypha_shm::Transport as BackendTransport;
use hypha_testkit::{unique_name, wait_until};

const DATA_TYPE: &str = "refused_test/Reading";
const STREAM_MD5: &str = "b3087778e93fcd34cc8d65bc54e850d1";
const STREAM_DEFINITION: &str = "int32 value\n";
/// The schema the wrong frame names.
const OTHER_MD5: &str = "f79835def461350458ead76f07016dd7";
/// How long the test waits for a frame to cross the transport before it calls it lost.
const HANG_LIMIT: Duration = Duration::from_secs(60);

/// A step that records what its input holds.
struct Observer {
    verdicts: Arc<Mutex<Vec<u32>>>,
    steps: Arc<AtomicU64>,
}

impl CycleStepHandler for Observer {
    fn step(
        &mut self,
        image: &ImageView<'_>,
        _time: &HyphaCycleTime,
        _emission: &mut EmissionView<'_, '_>,
    ) -> CallbackAction {
        let view = safe::image_binding(image, 0).expect("the input");
        self.verdicts.lock().expect("verdicts").push(view.health.capture.verdict);
        self.steps.fetch_add(1, Ordering::SeqCst);
        CallbackAction::Continue
    }
}

fn mismatches(subscriber: &HyphaSubscriber) -> u64 {
    let mut found = None;
    subscriber_metrics(subscriber, &mut |metric, value| {
        if metric == "integrity.schema_mismatch" {
            found = Some(value);
        }
    });
    found.expect("the metric")
}

#[test]
fn a_refused_frame_is_counted_and_never_reaches_the_step_of_either_drain() {
    for mode in [HyphaCycleInputMode::Latest, HyphaCycleInputMode::Queued] {
        let node = node_create(&unique_name("refused_frame"), None, None).expect("node");
        let topic = format!("/refused/{}", unique_name("frame"));
        let transport = BackendTransport::with_name(&unique_name("refused_sender")).expect("bus");
        let spec = TopicSpec::new(&topic)
            .with_type(DATA_TYPE)
            .with_md5(STREAM_MD5)
            .with_definition(STREAM_DEFINITION);
        let wrong = transport.publish(&spec).expect("a publisher of the stream");
        let identity = SubscriberIdentity {
            data_type: DATA_TYPE,
            expected_md5: Some(STREAM_MD5),
            definition: "",
        };
        let settings = SubscriberSettings {
            depth: 16,
            no_publisher_warning_after_nanos: HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS,
            request: QosRequest::Undeclared,
        };
        let reader = subscribe_typed(&node, &topic, &identity, settings).expect("a subscriber");

        let lease = safe::node_default_waitset(&node).expect("the default WaitSet");
        let set = lease.waitset().expect("the WaitSet");
        let input = safe::input_source_create(set, Some(Arc::clone(&reader)))
            .map_err(|(error, _)| error)
            .expect("a source");
        let (verdicts, steps) = (Arc::new(Mutex::new(Vec::new())), Arc::new(AtomicU64::new(0)));
        let observer = Observer { verdicts: Arc::clone(&verdicts), steps: Arc::clone(&steps) };
        let adopt =
            move |_, _: &Arc<CycleSnapshots>| -> Box<dyn CycleStepHandler> { Box::new(observer) };
        let cycle = safe::cycle_create(set, "refused", 10_000_000, Some(adopt)).expect("a cycle");
        let options = HyphaCycleBindingOptions {
            mode: mode as u32,
            max_samples_per_iteration: 1,
            optional: 0,
        };
        safe::cycle_bind_input(set, cycle, &input, &options).expect("an input");
        safe::cycle_commit(set, cycle).expect("a commit");

        let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
        let mut loan = wrong.loan(4).expect("a loan");
        loan.as_mut_bytes().copy_from_slice(&[1, 0, 0, 0]);
        let metadata = hypha_wire::frame::FrameMetadata {
            schema_hash: hypha_wire::schema_hash_from_md5(OTHER_MD5).expect("a schema hash"),
            publisher_id: 1,
            sequence: 1,
            transport_sent_nanos: now,
            framework_sent_nanos: now,
        };
        loan.send_frame(metadata, 0).expect("a send");

        // Each tick drains the input before its step. The frame crosses the transport on its
        // own time; the test waits for the count, not for a time.
        let refused = wait_until(HANG_LIMIT, || {
            assert_eq!(safe::cycle_tick(set, cycle, 0), CallbackAction::Continue, "{mode:?}");
            mismatches(&reader) > 0
        });
        assert!(refused, "{mode:?}: the wrong frame was not refused");
        assert_eq!(mismatches(&reader), 1, "{mode:?}");
        assert_eq!(safe::cycle_tick(set, cycle, 0), CallbackAction::Continue, "{mode:?}");
        let ran = usize::try_from(steps.load(Ordering::SeqCst)).expect("a few steps");
        let seen = verdicts.lock().expect("verdicts").clone();
        assert_eq!(seen, vec![HYPHA_CYCLE_VERDICT_NEVER_ARRIVED; ran], "{mode:?}");
        assert!(ran > 0, "{mode:?}: the steps ran");
        drop(lease);
        safe::node_destroy(&node);
    }
}

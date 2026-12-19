//! A step reads its image and its held sample and stages a message through the C calls, and
//! a registration call it makes is refused while the handle stays with the caller.

use super::*;
use crate::common::cycle::{
    bind_input, bind_output, binding, commit, health, image_binding, source,
};
use crate::common::emit_message;
use crate::common::pull::run_until_serving;

/// What the step saw, read by the test after the run.
#[derive(Default)]
struct Seen {
    binding: Option<Result<HyphaInputState, HyphaStatus>>,
    /// Binding 99, and binding 0 into a null out.
    refused_bindings: Vec<HyphaStatus>,
    payload: Vec<u8>,
    /// Sample 99 of binding 0, sample 0 of binding 99, the held sample of binding 0 into a
    /// null out and that of binding 99.
    refused_samples: Vec<HyphaStatus>,
    /// The held sample of binding 0.
    held: Vec<u8>,
    emitted: Option<HyphaStatus>,
    /// The bind of a publisher to another cycle, inside the step.
    output_bind: Option<HyphaStatus>,
}

struct Context {
    seen: Mutex<Seen>,
    pending: *mut HyphaCycle,
    publisher: *mut HyphaPublisher,
}

fn sample_view() -> HyphaCycleSampleView {
    HyphaCycleSampleView {
        payload: ptr::null(),
        payload_len: 0,
        transport_sent_nanos: 0,
        sequence: 0,
        publisher_id: 0,
        publisher_sequence: 0,
    }
}

/// The work of the step: read the image, stage a message, and try to bind an output.
fn read_and_emit(context: &Context, step: HyphaStep) {
    // SAFETY: the step is this one's; the handles of the context outlive the run.
    unsafe {
        let mut seen = context.seen.lock().expect("seen");
        if seen.binding.is_some() {
            return;
        }
        seen.binding = Some(image_binding(step, 0));
        let mut view = super::common::cycle::sized_input();
        let mut unsized_view = HyphaInputState::default();
        seen.refused_bindings = vec![
            hypha_cycle_image_binding(step, 99, &raw mut view),
            hypha_cycle_image_binding(step, 0, ptr::null_mut()),
            hypha_cycle_image_binding(step, 0, &raw mut unsized_view),
            hypha_cycle_image_reject_sample(step, 0, 0, ptr::null_mut()),
            hypha_cycle_image_reject_sample(step, 0, 0, &raw mut unsized_view),
        ];
        let mut sample = sample_view();
        if hypha_cycle_image_sample(step, 0, 0, &raw mut sample) == HyphaStatus::Ok {
            seen.payload = std::slice::from_raw_parts(sample.payload, sample.payload_len).to_vec();
        }
        seen.refused_samples = vec![
            hypha_cycle_image_sample(step, 0, 99, &raw mut sample),
            hypha_cycle_image_sample(step, 99, 0, &raw mut sample),
            hypha_cycle_image_held(step, 0, ptr::null_mut()),
            hypha_cycle_image_held(step, 99, &raw mut sample),
        ];
        if hypha_cycle_image_held(step, 0, &raw mut sample) == HyphaStatus::Ok {
            seen.held = std::slice::from_raw_parts(sample.payload, sample.payload_len).to_vec();
        }
        seen.emitted = Some(emit_message(step, 0, &[100, 101]));
        let mut index = 99;
        seen.output_bind =
            Some(hypha_cycle_bind_output(context.pending, context.publisher, 1, &raw mut index));
    }
}

#[test]
fn a_step_reads_its_image_and_stages_a_message_through_the_c_calls() {
    let rig = Rig::new("cyc_exec");
    // SAFETY: the rig's handles are live; the context outlives both cycles.
    unsafe {
        let (output, sub_out) = create_pubsub(rig.node, &format!("/{}", unique("exec_out")), 4);
        let (spare, sub_spare) = create_pubsub(rig.node, &format!("/{}", unique("exec_spare")), 4);
        let pending = super::common::cycle::create(rig.waitset, "pending", 10_000_000);
        let context = Context { seen: Mutex::new(Seen::default()), pending, publisher: spare };
        let cycle = super::common::cycle::create(rig.waitset, "exec", 10_000_000);
        let input = source(rig.waitset, rig.subscriber);
        bind_input(cycle, input, HyphaCycleInputMode::Latest, 1);
        bind_output(cycle, output, 1);
        commit(cycle);
        send_payload(rig.publisher, &[10, 20, 30, 40]);
        let stepped = || context.seen.lock().is_ok_and(|seen| seen.binding.is_some());
        let serve = |work: &HyphaWork| {
            if work.kind == HYPHA_WORK_STEP {
                read_and_emit(&context, work.token);
            }
            HyphaStatus::Ok
        };
        assert!(run_until_serving(rig.waitset, stepped, serve), "the cycle never stepped");

        let seen = context.seen.lock().expect("seen");
        let view = seen.binding.expect("the step read").expect("binding 0");
        assert_eq!(view.capture.verdict, HYPHA_CYCLE_VERDICT_USABLE);
        assert_eq!((view.has_capture, view.capture.sample_count, view.capture.has_held), (1, 1, 1));
        assert_eq!((view.capture.stagnant, view.capture.late), (0, 0), "unsupervised");
        assert!(view.transport.loan_budget > 0, "the image carries the transport counters");
        assert_eq!(seen.refused_bindings, [HyphaStatus::InvalidArgument; 5]);
        assert_eq!(seen.payload, [10, 20, 30, 40]);
        let invalid = HyphaStatus::InvalidArgument;
        let refused = [HyphaStatus::NotAvailable, invalid, invalid, invalid];
        assert_eq!(seen.refused_samples, refused);
        assert_eq!(seen.held, [10, 20, 30, 40], "the held sample is the one the step took");
        assert_eq!(seen.emitted, Some(HyphaStatus::Ok));
        // A cycle is configured inside a step as it is outside a run; the publisher is its own.
        assert_eq!(seen.output_bind, Some(HyphaStatus::Ok), "inside a run");
        drop(seen);
        assert!(health(cycle).iterations >= 1);
        assert_eq!(binding(cycle, 0).capture.verdict, HYPHA_CYCLE_VERDICT_USABLE);
        hypha_cycle_destroy(cycle);
        hypha_cycle_destroy(pending);
        hypha_input_source_destroy(input);
        hypha_subscriber_destroy(sub_out);
        hypha_subscriber_destroy(sub_spare);
        hypha_publisher_destroy(rig.publisher);
    }
}

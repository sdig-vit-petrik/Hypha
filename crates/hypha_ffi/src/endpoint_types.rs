//! The `#[repr(C)]` options and views of the endpoint calls, and their conversions from and
//! to the plain types of `hypha_node`.

use std::os::raw::c_char;

use hypha_node::safe::FrameIdentity;

/// Endpoint options of a publisher, passed to `hypha_publish`. The caller owns the struct;
/// it holds no pointer and needs no destruction. A topic's service is not configured: every
/// topic admits 64 publishers and 64 subscribers, and a 65th is
/// `HYPHA_STATUS_RESOURCE_LIMIT`.
///
/// `size` is `sizeof(HyphaPublisherOptions)` of the caller's header, and it must equal the
/// library's: any other value is `HYPHA_STATUS_INVALID_ARGUMENT`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaPublisherOptions {
    /// Set by the caller to `sizeof(HyphaPublisherOptions)`; the library checks it exactly.
    pub size: u32,
    /// 1: a late subscriber still receives the most recent sample; 0: it does not. Any other
    /// value is `HYPHA_STATUS_INVALID_ARGUMENT`.
    pub latch: u8,
    /// Samples this publisher may hold on loan at once, 1 to 64. Zero selects the framework
    /// default, `PUBLISHER_LOANED_SAMPLES` (2). A value above 64 is
    /// `HYPHA_STATUS_RESOURCE_LIMIT`.
    pub loaned_samples: u32,
    /// The payload bound, in bytes, of a type whose size varies. Zero means growable. A
    /// fixed-size type is bounded to its exact encoded size. A bound above 4294967295, the
    /// largest payload a frame carries, or one that does not fit `size_t` is
    /// `HYPHA_STATUS_INVALID_ARGUMENT`; a larger loan or publish fails with
    /// `HYPHA_STATUS_TOO_LARGE` and sends nothing.
    pub max_payload: u64,
    /// The first slot size, in bytes, of a growable publisher: a hint, not a bound. Zero
    /// takes the framework default (4096). A value above the payload bound (4294967295 for a
    /// growable publisher), or one that does not fit `size_t`, is
    /// `HYPHA_STATUS_INVALID_ARGUMENT`.
    pub initial_payload: u64,
}

/// `sizeof(HyphaPublisherOptions)`, as the caller must pass it in `size`.
pub(crate) const PUBLISHER_OPTIONS_SIZE: u32 = struct_size::<HyphaPublisherOptions>();

impl Default for HyphaPublisherOptions {
    /// A publisher that does not latch, holds the default loans and grows from the default
    /// slot size, with `size` set to the library's own.
    fn default() -> Self {
        Self {
            size: PUBLISHER_OPTIONS_SIZE,
            latch: 0,
            loaned_samples: 0,
            max_payload: 0,
            initial_payload: 0,
        }
    }
}

/// Identity joined from the subscription topic and the frame header.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaSampleIdentity {
    /// Subscription topic bytes.
    pub topic: *const c_char,
    /// Topic byte count.
    pub topic_len: usize,
    /// Host monotonic time, in nanoseconds, at which the publisher sent the frame.
    pub transport_sent_nanos: u64,
    /// Framework time of the frame, in nanoseconds: simulated time on a sim-time node, and
    /// wall time otherwise. It is the time of the step for the output of a cycle, and the
    /// time of the send for any other publisher. Measure a latency with
    /// `transport_sent_nanos`.
    pub framework_sent_nanos: u64,
    /// 64-bit schema hash prefix from MD5.
    pub schema_hash: u64,
}

/// Endpoint options of a subscriber, passed to `hypha_subscribe_typed`. The caller owns
/// the struct; it holds no pointer and needs no destruction. Every subscriber of a topic is
/// equal, and a subscriber may open a topic before its publishers: a topic admits 64
/// subscribers, and a 65th is `HYPHA_STATUS_RESOURCE_LIMIT`.
///
/// `size` is `sizeof(HyphaSubscriberOptions)` of the caller's header, and it must equal the
/// library's: any other value is `HYPHA_STATUS_INVALID_ARGUMENT`.
#[repr(C)]
#[derive(Debug, Clone, Copy)]
pub struct HyphaSubscriberOptions {
    /// Set by the caller to `sizeof(HyphaSubscriberOptions)`; the library checks it exactly.
    pub size: u32,
    /// Number of pending samples retained for this subscriber: 1 to 256. Zero selects the
    /// default, 32. A depth above 256 is `HYPHA_STATUS_INVALID_ARGUMENT`.
    pub depth: usize,
    /// Warn once after this many nanoseconds without a connected publisher. Zero disables it.
    pub no_publisher_warning_after_nanos: u64,
}

/// `sizeof(HyphaSubscriberOptions)`, as the caller must pass it in `size`.
pub(crate) const SUBSCRIBER_OPTIONS_SIZE: u32 = struct_size::<HyphaSubscriberOptions>();

impl Default for HyphaSubscriberOptions {
    /// A subscriber of the default queue that never warns, with `size` set to the library's
    /// own.
    fn default() -> Self {
        Self { size: SUBSCRIBER_OPTIONS_SIZE, depth: 0, no_publisher_warning_after_nanos: 0 }
    }
}

/// Samples one input lost, by cause. Every count wraps. A plain value: nothing to destroy.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaInputLoss {
    /// Samples overwritten in the history before the input examined them.
    pub overflow: u64,
    /// Samples discarded by a queued work policy, newest-only passes included.
    pub work_limit: u64,
    /// Samples the transport lost, from sequence gaps. A subscriber counts every gap; a
    /// cycle input counts them only when it needs every sample.
    pub sequence: u64,
}

/// What the transport of one input counted: eight `uint64_t` of plain data, read one by
/// one and not at one instant. Every counter but `loan_budget`, `loan_held` and
/// `waiting_publishers` only grows, and wraps.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaInputTransport {
    /// Frames refused because their sequence was not newer than the last accepted one of
    /// their publisher. A lost frame is not one: it counts in `HyphaInputLoss.sequence`.
    pub not_newer: u64,
    /// Frames whose layout is not an hypha frame.
    pub invalid_frame: u64,
    /// Frames whose CRC-32C does not match.
    pub corrupt_payload: u64,
    /// Frames whose header names another schema than the stream they arrived on, a fault
    /// of their sender.
    pub schema_mismatch: u64,
    /// The owning samples the subscriber may hold at once.
    pub loan_budget: u64,
    /// The owning samples it holds now.
    pub loan_held: u64,
    /// Owning receives refused because the budget was full.
    pub loan_refused: u64,
    /// The live publishers of the subscriber's streams that have not admitted it yet: each
    /// waits for the chunk or the region its admission needs. A state, not a counter; the
    /// subscriber's stream from such a publisher starts at its admission.
    pub waiting_publishers: u64,
}

/// What a cycle's last step captured from one input. A plain subscriber has none.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaInputCapture {
    /// The age the verdict compared with the silence limit, on the capture clock.
    pub age_nanos: u64,
    /// Samples the source had accepted at capture. Wraps.
    pub received_total: u64,
    /// The sequence of the held sample. Zero when `has_held` is 0.
    pub held_sequence: u64,
    /// Samples the step discarded as work-limit drops, and samples a newest-only trigger
    /// passed.
    pub work_limit_drops: u64,
    /// Usable samples selected for the step.
    pub sample_count: usize,
    /// One of the `HYPHA_CYCLE_VERDICT_*` values.
    pub verdict: u32,
    /// 1 when a held sample exists, else 0.
    pub has_held: u8,
    /// 1 when the alive counter stood unchanged within the stagnation limit, else 0.
    pub stagnant: u8,
    /// 1 when no sample came within the silence limit, an input that never arrived and
    /// has passed its limit included; else 0. It can stand beside a verdict of never
    /// arrived. Always 0 for an unsupervised input.
    pub late: u8,
    /// 1 when the input is ok for its node: unwired, advisory, or usable and not
    /// stagnant; else 0.
    pub ok: u8,
}

/// The state of one input: what `hypha_subscriber_state` writes for a subscriber. The
/// library fills every field; the caller sets `size` and nothing else, and owns the struct.
/// There is nothing to destroy and no pointer in it.
///
/// `size` is `sizeof(HyphaInputState)` of the caller's header, and it must equal the
/// library's: any other value is `HYPHA_STATUS_INVALID_ARGUMENT` and nothing is written.
#[repr(C)]
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HyphaInputState {
    /// Set by the caller to `sizeof(HyphaInputState)`; the library checks it exactly.
    pub size: u32,
    /// 1 when `capture` holds a cycle's capture, else 0. Always 0 for a subscriber.
    pub has_capture: u8,
    /// The last step's capture. Zero when `has_capture` is 0.
    pub capture: HyphaInputCapture,
    /// The samples the input never delivered.
    pub loss: HyphaInputLoss,
    /// Samples rejected because they were older than the silence limit. Wraps.
    pub age_rejections: u64,
    /// The counters of the input's subscriber.
    pub transport: HyphaInputTransport,
}

impl From<&FrameIdentity<'_>> for HyphaSampleIdentity {
    /// The C view of `identity`, which borrows its topic.
    fn from(identity: &FrameIdentity<'_>) -> Self {
        let topic = identity.topic.as_bytes();
        Self {
            topic: topic.as_ptr().cast::<c_char>(),
            topic_len: topic.len(),
            transport_sent_nanos: identity.transport_sent_nanos,
            framework_sent_nanos: identity.framework_sent_nanos,
            schema_hash: identity.schema_hash,
        }
    }
}

impl From<hypha_node::Transport> for HyphaInputTransport {
    fn from(transport: hypha_node::Transport) -> Self {
        Self {
            not_newer: transport.not_newer,
            invalid_frame: transport.invalid_frame,
            corrupt_payload: transport.corrupt_payload,
            schema_mismatch: transport.schema_mismatch,
            loan_budget: transport.loan_budget,
            loan_held: transport.loan_held,
            loan_refused: transport.loan_refused,
            waiting_publishers: transport.waiting_publishers,
        }
    }
}

impl From<hypha_node::InputCapture> for HyphaInputCapture {
    fn from(capture: hypha_node::InputCapture) -> Self {
        Self {
            age_nanos: capture.age_nanos,
            received_total: capture.received_total,
            held_sequence: capture.held_sequence.unwrap_or(0),
            work_limit_drops: capture.work_limit_drops,
            sample_count: capture.sample_count,
            verdict: u32::from(capture.verdict.code()),
            has_held: u8::from(capture.held_sequence.is_some()),
            stagnant: u8::from(capture.stagnant),
            late: u8::from(capture.late),
            ok: u8::from(capture.ok),
        }
    }
}

impl From<hypha_node::InputState> for HyphaInputState {
    /// The C view of `state`, with `size` set to the library's own. The identity of the
    /// input (topic, type, MD5) is not in the C view: the caller holds the input.
    fn from(state: hypha_node::InputState) -> Self {
        Self {
            size: INPUT_STATE_SIZE,
            has_capture: u8::from(state.capture.is_some()),
            capture: state.capture.map(HyphaInputCapture::from).unwrap_or_default(),
            loss: HyphaInputLoss {
                overflow: state.loss.overflow,
                work_limit: state.loss.work_limit,
                sequence: state.loss.sequence,
            },
            age_rejections: state.age_rejections,
            transport: state.transport.into(),
        }
    }
}

/// `sizeof(HyphaInputState)`, as the caller must pass it in `size`.
pub(crate) const INPUT_STATE_SIZE: u32 = struct_size::<HyphaInputState>();

/// `sizeof(T)` as the `uint32_t` of a `size` field; the build fails for a larger struct.
const fn struct_size<T>() -> u32 {
    // COVERAGE: only the compiler runs this, in the `const` items above; the build fails for a
    // larger struct, and no test calls it.
    let size = size_of::<T>();
    assert!(size <= u32::MAX as usize);
    #[expect(clippy::cast_possible_truncation, reason = "checked on the line above")]
    {
        size as u32
    }
} // COVERAGE: see the first line of the function

//! The C ABI wrappers of `hypha_node::subscriber`.

use std::os::raw::c_char;
use std::sync::Arc;

use crate::HyphaStatus;
use crate::boundary::{
    borrow_str, handle_ref, read_in, require_non_null, require_size, try_guard, write_out,
    write_text,
};
use crate::endpoint_types::{
    HyphaInputState, HyphaSampleIdentity, HyphaSubscriberOptions, INPUT_STATE_SIZE,
    SUBSCRIBER_OPTIONS_SIZE,
};
use hypha_node::safe::SampleDelivery;
use hypha_node::safe::{
    HyphaNode, HyphaSubscriber, SubscriberIdentity, SubscriberSettings, subscribe_typed,
    subscriber_state, subscriber_topic,
};

/// One taken sample of a work item. Its payload and topic are valid until the item is done.
#[repr(C)]
pub struct HyphaDelivery {
    /// The message payload.
    pub payload: *const u8,
    /// Payload byte count.
    pub payload_len: usize,
    /// Topic, schema hash and send times.
    pub identity: HyphaSampleIdentity,
    /// Nanoseconds between the send and this delivery, on the host monotonic clock.
    pub transport_age_nanos: u64,
}

impl HyphaDelivery {
    /// No sample: null pointers and zero counts. A function, not an associated constant, so
    /// that cbindgen leaves the header alone.
    #[must_use]
    pub const fn none() -> Self {
        // COVERAGE: nothing in the repository calls it; it stays as the empty value of a public
        // struct, and removing it would change the crate's API.
        // SAFETY: a null pointer and zero are valid values of every field.
        unsafe { std::mem::zeroed() }
    } // COVERAGE: see the first line of the function

    /// The C view of `delivery`, which borrows its payload and topic.
    pub(crate) fn from_view(delivery: &SampleDelivery<'_>) -> Self {
        Self {
            payload: delivery.payload.as_ptr(),
            payload_len: delivery.payload.len(),
            identity: HyphaSampleIdentity::from(&delivery.identity),
            transport_age_nanos: delivery.transport_age_nanos,
        }
    }
}

/// Subscribe to `topic` with `options` and record `data_type` (length 0: empty) in the node
/// introspection. A topic carries one stream for each schema: with `expected_md5` the
/// subscriber reads that schema's stream alone, and without one (length 0) every stream of
/// the topic that exists at creation, polled, creating none (`NotAvailable` when there is
/// none). `definition` (length 0: none) is the definition of `expected_md5`
/// (length 0: none); with one, a non-empty `data_type` and a valid `expected_md5` are
/// required (`InvalidSchema` otherwise). A subscriber of a literal topic with an MD5 creates
/// the topic's stream when no publisher has. `options` is the caller's, read during the
/// call; its `size` must be `sizeof(HyphaSubscriberOptions)`. `InvalidArgument`: a null
/// `node`, `options` or `out`, a null `data_type`, `expected_md5` or `definition` with a
/// length above zero, an `options.size` the library does not know, or a depth above 256.
/// `ResourceLimit`: the topic holds its 64 subscribers. `InvalidTopic`: a `~/` topic on a
/// CLI tool node. On `Ok`, `*out` holds a subscriber the caller owns and releases with
/// `hypha_subscriber_destroy`; on any other status `*out` is unwritten.
/// # Safety
/// `topic`, `data_type`, `expected_md5` and `definition` point to their lengths of bytes.
/// `options` is null or points to a readable `uint32_t` `size` and, when that is
/// `sizeof(HyphaSubscriberOptions)`, to an initialized [`HyphaSubscriberOptions`]. `node` is
/// null or a live node handle. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_subscribe_typed(
    node: *mut HyphaNode,
    topic: *const c_char,
    topic_len: usize,
    data_type: *const c_char,
    data_type_len: usize,
    expected_md5: *const c_char,
    expected_md5_len: usize,
    definition: *const c_char,
    definition_len: usize,
    options: *const HyphaSubscriberOptions,
    out: *mut *mut HyphaSubscriber,
) -> HyphaStatus {
    try_guard("hypha_subscribe_typed", || {
        let data_type =
            // SAFETY: `data_type` is null or points to `data_type_len` readable bytes (`# Safety`
            // of this function).
            if data_type_len == 0 { "" } else { unsafe { borrow_str(data_type, data_type_len) }? };
        // SAFETY: `options` is null or points to a readable `size` (`# Safety` of this
        // function).
        unsafe { require_size(options, SUBSCRIBER_OPTIONS_SIZE) }?;
        // SAFETY: `options` is non-null and, its size checked, an initialised value (`# Safety`
        // of this function).
        let options = unsafe { read_in(options) }?;
        let expected_md5 = if expected_md5_len == 0 {
            None
        } else {
            // SAFETY: `expected_md5` is null or points to `expected_md5_len` readable bytes (`#
            // Safety` of this function).
            Some(unsafe { borrow_str(expected_md5, expected_md5_len) }?)
        };
        let definition = if definition_len == 0 {
            ""
        } else {
            // SAFETY: `definition` is null or points to `definition_len` readable bytes (`# Safety`
            // of this function).
            unsafe { borrow_str(definition, definition_len) }?
        };
        // SAFETY: `node` is null or a live handle that nothing writes during the call
        // (`# Safety` of this function).
        let session = unsafe { handle_ref(node) }?;
        require_non_null(out)?;
        // SAFETY: `topic` is null or points to `topic_len` readable bytes (`# Safety` of this
        // function).
        let topic = unsafe { borrow_str(topic, topic_len) }?;
        let identity = SubscriberIdentity { data_type, expected_md5, definition };
        let settings = SubscriberSettings {
            depth: options.depth,
            no_publisher_warning_after_nanos: options.no_publisher_warning_after_nanos,
        };
        let subscriber = subscribe_typed(session, topic, &identity, settings)?;
        // An `Arc`: a `WaitSet` registration shares the subscriber.
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, Arc::into_raw(subscriber).cast_mut()) }
    })
}

/// Write the state of `subscriber` to `*out`: the frames it lost before it read them by
/// cause (`loss`), the frames it refused and its loan budget (`transport`). It is a bare
/// reader: `has_capture` is 0 and the age rejections are 0. Each counter is read
/// atomically, the whole not at one instant. Any thread may call it. `*out` is caller
/// storage of one `HyphaInputState`, with nothing to destroy; the caller sets
/// `out->size` to `sizeof(HyphaInputState)` and nothing else. `InvalidArgument`, with
/// `*out` unwritten, when `subscriber` or `out` is null or `out->size` is another value.
///
/// # Safety
/// `subscriber` is null or live for the call. `out` is null or one writable
/// `HyphaInputState` whose `size` is initialised.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_subscriber_state(
    subscriber: *const HyphaSubscriber,
    out: *mut HyphaInputState,
) -> HyphaStatus {
    try_guard("hypha_subscriber_state", || {
        // SAFETY: `subscriber` is null or live by the caller's contract.
        let endpoint = unsafe { handle_ref(subscriber) }?;
        // SAFETY: `out` is null or readable for its `size` (`# Safety` of this function).
        unsafe { require_size(out, INPUT_STATE_SIZE) }?;
        // SAFETY: `out` is non-null (checked above) and writable by the caller's contract.
        unsafe { write_out(out, subscriber_state(endpoint).into()) }
    })
}

/// Write the topic `subscriber` resolved at creation, and its length to `out_len`.
/// `TooLarge` when `capacity` is too small; `out_len` then holds the length.
///
/// # Safety
/// `subscriber` is null or live. `out` is null or `capacity` writable bytes. `out_len`
/// points to a writable `size_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_subscriber_topic(
    subscriber: *const HyphaSubscriber,
    out: *mut c_char,
    capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_subscriber_topic", || {
        // SAFETY: `subscriber` is null or a live handle that nothing writes during the call (`#
        // Safety` of this function).
        let endpoint = unsafe { handle_ref(subscriber) }?;
        // SAFETY: `out` is null or `capacity` writable bytes, and `out_len` is null or a writable
        // `usize` (`# Safety` of this function).
        unsafe { write_text(subscriber_topic(endpoint), out, capacity, out_len) }
    })
}

/// Release the caller's subscriber handle; a `WaitSet` registration that shares it keeps
/// it alive until the detach. Null does nothing.
///
/// # Safety
/// `subscriber` must come from `hypha_subscribe_typed` and must not be used afterwards.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_subscriber_destroy(subscriber: *mut HyphaSubscriber) {
    if subscriber.is_null() {
        return;
    }
    // SAFETY: the handle is one `Arc` owner, used no more by the caller.
    drop(unsafe { Arc::from_raw(subscriber.cast_const()) });
}

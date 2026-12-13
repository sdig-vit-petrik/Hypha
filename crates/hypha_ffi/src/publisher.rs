//! The C ABI wrappers of `hypha_node::publisher`.

use crate::HyphaStatus;
use crate::boundary::try_guard;
use crate::boundary::{
    borrow_str, flag, handle_ref, read_in, require_non_null, require_size, take_box, write_out,
};
use crate::endpoint_types::{HyphaPublisherOptions, PUBLISHER_OPTIONS_SIZE};
use hypha_node::safe::{
    HyphaNode, HyphaPublisher, PublisherSettings, payload_capacity, publish,
    publisher_subscriber_count,
};
use std::os::raw::c_char;

/// Publish `topic` with the endpoint `options`. The topic's service is not configured: every
/// topic admits 64 publishers, and a 65th is `ResourceLimit`.
///
/// `topic`, `data_type`, `md5` and `definition` are UTF-8 of their lengths, borrowed for the
/// call. `options` is the caller's, read during the call; its `size` must be
/// `sizeof(HyphaPublisherOptions)`. On `Ok`, `*out` holds a publisher the caller owns and
/// releases with `hypha_publisher_destroy`; on any other status `*out` is unwritten.
/// `InvalidArgument`: a null `node`, `options` or `out`, a null string with a nonzero length,
/// an `options.size` or `options.latch` the library does not know, or a payload bound that
/// does not fit `size_t`. `InvalidTopic`: a `definition` that does not match `md5`, or a
/// `~/` topic on a CLI tool node.
/// # Safety
/// `topic`, `data_type`, `md5` and `definition` point to their lengths of bytes.
/// `options` is null or points to a readable `uint32_t` `size` and, when that is
/// `sizeof(HyphaPublisherOptions)`, to an initialized [`HyphaPublisherOptions`]. `node` is
/// null or a live node handle. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_publish(
    node: *mut HyphaNode,
    topic: *const c_char,
    topic_len: usize,
    data_type: *const c_char,
    data_type_len: usize,
    md5: *const c_char,
    md5_len: usize,
    definition: *const c_char,
    definition_len: usize,
    options: *const HyphaPublisherOptions,
    out: *mut *mut HyphaPublisher,
) -> HyphaStatus {
    try_guard("hypha_publish", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call
        // (`# Safety` of this function).
        let session = unsafe { handle_ref(node) }?;
        require_non_null(out)?;
        // SAFETY: `topic` is null or points to `topic_len` readable bytes (`# Safety` of this
        // function).
        let topic = unsafe { borrow_str(topic, topic_len) }?;
        // SAFETY: `data_type` is null or points to `data_type_len` readable bytes (`# Safety` of
        // this function).
        let data_type = unsafe { borrow_str(data_type, data_type_len) }?;
        // SAFETY: `md5` is null or points to `md5_len` readable bytes (`# Safety` of this
        // function).
        let md5 = unsafe { borrow_str(md5, md5_len) }?;
        // SAFETY: `definition` is null or points to `definition_len` readable bytes (`# Safety` of
        // this function).
        let definition = unsafe { borrow_str(definition, definition_len) }?;
        // SAFETY: `options` is null or points to a readable `size` (`# Safety` of this
        // function).
        unsafe { require_size(options, PUBLISHER_OPTIONS_SIZE) }?;
        // SAFETY: `options` is non-null and, its size checked, an initialised value (`# Safety`
        // of this function).
        let options = unsafe { read_in(options) }?;
        let initial_payload =
            usize::try_from(options.initial_payload).map_err(|_| HyphaStatus::InvalidArgument)?;
        let payload = payload_capacity(options.max_payload)?;
        let settings = PublisherSettings {
            latch: flag(options.latch, "options.latch")?,
            loaned_samples: options.loaned_samples,
            payload,
            initial_payload,
        };
        let publisher = publish(session, topic, data_type, md5, definition, settings)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, Box::into_raw(Box::new(publisher))) }
    })
}

/// Release a publisher. Passing null is allowed and does nothing.
///
/// # Safety
/// `publisher` must come from `hypha_publish` and must not be used afterwards.
/// Every loan taken from it must be released first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_publisher_destroy(publisher: *mut HyphaPublisher) {
    // SAFETY: `publisher` is null or a handle this library made with `Box::into_raw`, and the
    // caller gives it up here (`# Safety` of this function).
    drop(unsafe { take_box(publisher) });
}

/// Write the number of subscribers connected to the publisher's topic to `out`.
/// `InvalidArgument`: a null `publisher` or `out`, and `out` is left unchanged.
/// `NotAvailable`: the transport cannot count them.
///
/// # Safety
/// `publisher` must come from `hypha_publish`, or be null. `out` is null or
/// writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_publisher_subscriber_count(
    publisher: *const HyphaPublisher,
    out: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_publisher_subscriber_count", || {
        // SAFETY: `publisher` is null or a live handle that nothing writes during the call
        // (`# Safety` of this function).
        let endpoint = unsafe { handle_ref(publisher) }?;
        require_non_null(out)?;
        // COVERAGE: `hypha_shm` always knows its subscriber count; `None` would be a backend that cannot count.
        let count = publisher_subscriber_count(endpoint).ok_or(HyphaStatus::NotAvailable)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, count) }
    })
}

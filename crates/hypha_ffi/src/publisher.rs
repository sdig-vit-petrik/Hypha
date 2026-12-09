//! The C ABI wrappers of `hypha_node::publisher`.

use crate::HyphaStatus;
use crate::boundary::try_guard;
use crate::boundary::{
    borrow_str, flag, handle_ref, read_in, require_non_null, take_box, write_out,
};
use crate::endpoint_types::HyphaPublisherOptions;
use hypha_node::safe::{
    HyphaNode, HyphaPublisher, PublisherSettings, publish_with_qos, publisher_subscriber_count,
    read_declaration,
};
use std::os::raw::c_char;

/// Publish `topic` with the endpoint `options`.
///
/// With `options.latch` 1, a late subscriber still receives the most recent samples; 0
/// switches that off, and any other value is `InvalidArgument`. `InvalidTopic`: a `definition` that does not match `md5`, or a `~/` topic on
/// a CLI tool node. `InvalidArgument`: a null `node`, `options` or `out`.
/// # Safety
/// `topic`, `data_type`, `md5` and `definition` point to their lengths of bytes.
/// `options` points to an initialized [`HyphaPublisherOptions`]. `node` is null or a live
/// node handle. `out` is null or writable. The caller releases the publisher with
/// `hypha_publisher_destroy`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_publish_with_qos(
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
    try_guard("hypha_publish_with_qos", || {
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
        // SAFETY: `options` is null or points to an initialised value (`# Safety` of this
        // function).
        let options = unsafe { read_in(options) }?;
        // SAFETY: `options.qos.name` points to `name_len` readable bytes (`# Safety` of this
        // function).
        let qos = unsafe { options.qos.settings() }?;
        let settings = PublisherSettings {
            latch: flag(options.latch, "options.latch")?,
            loaned_samples: options.loaned_samples,
            declaration: read_declaration(&qos)?,
        };
        let publisher = publish_with_qos(session, topic, data_type, md5, definition, settings)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, Box::into_raw(Box::new(publisher))) }
    })
}

/// Release a publisher. Passing null is allowed and does nothing.
///
/// # Safety
/// `publisher` must come from `hypha_publish_with_qos` and must not be used afterwards.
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
/// `publisher` must come from `hypha_publish_with_qos`, or be null. `out` is null or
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

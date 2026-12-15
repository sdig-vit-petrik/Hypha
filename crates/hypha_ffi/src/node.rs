//! The C ABI wrappers of `hypha_node::node`, checks, discovery and state.

use std::os::raw::c_char;
use std::sync::Arc;

use crate::HyphaStatus;
#[cfg(feature = "graph")]
use crate::boundary::take_box;
use crate::boundary::{
    borrow_bytes_mut, borrow_slice, borrow_str, handle_ref, try_guard, write_out, write_text,
};
use crate::value_types::HyphaNodeCheck;
use hypha_core::message::EncodeInto;
use hypha_node::safe::{
    HyphaNode, check_row, node_create, node_destroy, node_name, node_ok, node_set_checks,
    node_shutdown, node_state,
};
#[cfg(feature = "graph")]
use hypha_node::safe::{ListedNode, ListedServicePort, list_nodes, list_service_ports};

/// Write the name of `node` (`node.name` when the parameter file sets it) to `out`.
/// `TooLarge` when `capacity` is too small; `out_len` then holds the length, and no
/// byte is written.
///
/// # Safety
/// `node` is live. `out` is null or `capacity` writable bytes. `out_len` points to a
/// writable `size_t`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_name(
    node: *const HyphaNode,
    out: *mut c_char,
    capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_node_name", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        // SAFETY: `out` is null or `capacity` writable bytes, and `out_len` is null or a writable
        // `usize` (`# Safety` of this function).
        unsafe { write_text(node_name(session), out, capacity, out_len) }
    })
}

/// Create a node called `name`: `[a-z][a-z0-9_]`, at most 64 bytes, that no live node of
/// another process in the domain holds (`InvalidState`), or a CLI tool name `_hyphacli_`
/// plus a node name (64 bytes in all), which any number of processes may hold. A
/// non-null `config` (still owned by the caller) supplies the parameters; a zero
/// `parameter_file_len` shares them, a nonzero one must name the file the configuration
/// was loaded from (`InvalidArgument` otherwise, and the log names both files): a process
/// reads one parameter file. A null `config` loads `parameter_file`, or none when the
/// length is 0. `Backend`: the dead run of its own name cannot be reclaimed.
/// # Safety
/// `name` points to `name_len` bytes, `parameter_file` to `parameter_file_len` bytes when
/// nonzero; `config` is null or live; `out` points to one writable pointer. The caller
/// releases the node with `hypha_node_destroy`.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_create(
    name: *const c_char,
    name_len: usize,
    parameter_file: *const c_char,
    parameter_file_len: usize,
    config: *const hypha_node::config::HyphaConfig,
    out: *mut *mut HyphaNode,
) -> HyphaStatus {
    // Installed before the arguments are read, so a refusal of one reaches the log.
    hypha_log::install();
    try_guard("hypha_node_create", || {
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        // SAFETY: `name` is null or points to `name_len` readable bytes (`# Safety` of this
        // function).
        let code_name = unsafe { borrow_str(name, name_len) }.map_err(refuse_text)?;
        let parameter_file = if parameter_file_len == 0 {
            None
        } else {
            // SAFETY: `parameter_file` is null or points to `parameter_file_len` readable bytes (`#
            // Safety` of this function).
            Some(unsafe { borrow_str(parameter_file, parameter_file_len) }.map_err(refuse_text)?)
        };
        // SAFETY: `config` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let prepared = if config.is_null() { None } else { Some(unsafe { handle_ref(config) }?) };
        let node = node_create(crate::replay::source(), code_name, parameter_file, prepared)?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, Arc::into_raw(node).cast_mut()) }
    })
}

/// Release a node. Passing null is allowed and does nothing.
///
/// # Safety
/// `node` must come from `hypha_node_create` and must not be used afterwards.
/// Every endpoint made from it must be released first.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_destroy(node: *mut HyphaNode) {
    if node.is_null() {
        return;
    }
    // SAFETY: the handle is the owner `hypha_node_create` handed out, used no more.
    let owned = unsafe { Arc::from_raw(node.cast_const()) };
    node_destroy(&owned);
    drop(owned);
}

/// Write 1 to `out` while the node has not been asked to stop, by `hypha_node_shutdown` or by
/// SIGINT or SIGTERM, which stop every node of the process for good, else 0.
/// `InvalidArgument`: a null `node` or `out`, and `out` is left unchanged.
///
/// # Safety
/// `node` must come from `hypha_node_create`, or be null. `out` is null or writable.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_ok(node: *const HyphaNode, out: *mut u8) -> HyphaStatus {
    try_guard("hypha_node_ok", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        // SAFETY: `out` is null or writable storage for one value (`# Safety` of this function).
        unsafe { write_out(out, u8::from(node_ok(session))) }
    })
}

/// Ask the node to stop: `hypha_node_ok` then writes 0 for it. Null does nothing.
///
/// # Safety
/// `node` must come from `hypha_node_create`, or be null.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_shutdown(node: *mut HyphaNode) {
    // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety` of
    // this function).
    if let Ok(session) = unsafe { handle_ref(node) } {
        node_shutdown(session);
    }
}

/// Report the checks of `owner` to `node`: named facts of the application (the device is
/// connected, the fix is held), each with a level and a message, which `~/state` carries
/// in `hypha_msgs/NodeState.checks`. A check at `ERROR` or `STALE` makes the state of the
/// node `DEGRADED`, as a required input that is not ok does; `WARN` and `OK` show and
/// change nothing else.
///
/// The call replaces the whole set that `owner` reported before; `count` 0 removes it. An
/// owner is any number its caller picks and keeps (`hypha::DiagnosticUpdater` uses its
/// own address); owners do not see each other's checks, and a name may repeat. At most 64
/// checks in all, each name 1 to 128 bytes and each message at most 256 bytes, a longer one
/// cut and ended in `...`. `InvalidArgument`: a null `node`, a null `checks` with a count,
/// a null text with a length, text that is not UTF-8, an empty or too long name or a level
/// above 3. `TooLarge`: more than 64 checks in all. A refused call changes nothing and
/// records its reason for `hypha_last_error`. The texts are copied; the caller keeps them.
///
/// # Safety
/// `node` is live. `checks` is null or `count` readable `HyphaNodeCheck`, each with its
/// `name` and `message` pointing to as many readable bytes as their lengths say.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_set_checks(
    node: *const HyphaNode,
    owner: u64,
    checks: *const HyphaNodeCheck,
    count: usize,
) -> HyphaStatus {
    try_guard("hypha_node_set_checks", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        // SAFETY: `checks` is null or `count` readable checks (`# Safety` of this function).
        let given = unsafe { borrow_slice(checks, count) }?;
        let mut rows = Vec::with_capacity(given.len());
        for check in given {
            // SAFETY: each check's `name` points to `name_len` readable bytes (`# Safety` of
            // this function).
            let name = unsafe { optional_text(check.name, check.name_len) }?;
            // SAFETY: each check's `message` points to `message_len` readable bytes (`# Safety`
            // of this function).
            let message = unsafe { optional_text(check.message, check.message_len) }?;
            rows.push(check_row(name, check.level, message)?);
        }
        node_set_checks(session, owner, rows)?;
        Ok(())
    })
}

/// Judge the required inputs of `node` now and copy its state into `out` as a ROS 1
/// serialized `hypha_msgs/NodeState`. It logs and changes nothing.
///
/// `out_len` receives the length. When `capacity` is smaller, nothing is copied and
/// `TooLarge` is returned. `out` may be null only when `capacity` is 0. The caller owns
/// `out`.
///
/// # Safety
/// `node` is live. `out` is null or `capacity` writable bytes. `out_len` points to a
/// writable `size_t`. Call it on the thread that runs the node, or while none does.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_node_state(
    node: *const HyphaNode,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_node_state", || {
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        let state = node_state(session);
        // SAFETY: `out` is null or `capacity` writable bytes, and `out_len` points to a
        // writable `size_t` (`# Safety` of this function).
        unsafe { write_encoded(&state, out, capacity, out_len) }
    })
}

#[cfg(feature = "graph")]
/// One node of a [`HyphaGraph`], as `hypha_graph_node` reads it. The strings are UTF-8,
/// not NUL-terminated, and stay valid until `hypha_graph_destroy`.
#[repr(C)]
pub struct HyphaNodeInfo {
    /// The node's registered name.
    pub name: *const c_char,
    /// The byte count of `name`.
    pub name_len: usize,
    /// The node's executable name or path; empty when unknown.
    pub executable: *const c_char,
    /// The byte count of `executable`.
    pub executable_len: usize,
    /// Process ID.
    pub pid: i32,
    /// Whether the process is alive (1) or dead (0).
    pub alive: i32,
}

#[cfg(feature = "graph")]
/// One stream of a [`HyphaGraph`], a topic and a schema, as `hypha_graph_topic` reads it.
#[repr(C)]
pub struct HyphaTopicInfo {
    /// The topic name: UTF-8, not NUL-terminated, valid until `hypha_graph_destroy`.
    pub name: *const c_char,
    /// The byte count of `name`.
    pub name_len: usize,
    /// The schema hash of the stream's frames: the first eight bytes of the MD5, 0 for the
    /// stream of no schema.
    pub schema_hash: u64,
    /// The publishers of the stream outside the node that took the listing.
    pub publishers: usize,
    /// The subscribers of the stream outside the node that took the listing.
    pub subscribers: usize,
}

#[cfg(feature = "graph")]
/// One listing of the bus, taken at once by `hypha_graph_snapshot` or
/// `hypha_graph_snapshot_nodes`: its entries do not change while it lives. Opaque to C.
pub struct HyphaGraph {
    nodes: Vec<(Vec<u8>, Vec<u8>, i32, bool)>,
    topics: Vec<(Vec<u8>, u64, usize, usize)>,
}

#[cfg(feature = "graph")]
impl HyphaGraph {
    /// Every node the registry knows.
    fn of_nodes() -> Result<Self, HyphaStatus> {
        let mut graph = Self { nodes: Vec::new(), topics: Vec::new() };
        list_nodes(&mut |listed: &ListedNode<'_>| {
            graph.nodes.push((
                listed.name.to_bytes().to_vec(),
                listed.executable.to_bytes().to_vec(),
                listed.pid,
                listed.alive,
            ));
        })
        .map_err(HyphaStatus::from)?;
        Ok(graph)
    }
}

/// Take one listing of the bus: every node the registry knows, and every stream of the
/// domain with its publishers and subscribers outside `node`. A topic of two schemas is
/// listed twice. The counts go to `node_count` and `topic_count`; read the entries with
/// `hypha_graph_node` and `hypha_graph_topic`. The caller owns `*out` and releases it with
/// `hypha_graph_destroy`. `*out` is set to null first, so it is null after any error.
/// `InvalidArgument`: a null argument. `Backend`: the registry or the services cannot be
/// read. `InvalidFrame`: a topic name could not be listed.
///
/// # Safety
/// `node` is live or null. `out`, `node_count` and `topic_count` are null or writable.
#[cfg(feature = "graph")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_graph_snapshot(
    node: *const HyphaNode,
    out: *mut *mut HyphaGraph,
    node_count: *mut usize,
    topic_count: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_graph_snapshot", || {
        // SAFETY: `out` is null or writable (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        if node_count.is_null() || topic_count.is_null() {
            return Err(HyphaStatus::InvalidArgument);
        }
        // SAFETY: `node` is null or a live handle that nothing writes during the call (`# Safety`
        // of this function).
        let session = unsafe { handle_ref(node) }?;
        let mut graph = HyphaGraph::of_nodes()?;
        list_service_ports(session, &mut |port: &ListedServicePort<'_>| {
            graph.topics.push((
                port.name.to_bytes().to_vec(),
                port.schema_hash,
                port.publishers,
                port.subscribers,
            ));
        })
        .map_err(HyphaStatus::from)?;
        // SAFETY: `node_count` and `topic_count` are writable and not null, checked above
        // (`# Safety` of this function).
        unsafe { write_out(node_count, graph.nodes.len()) }?;
        // SAFETY: as above.
        unsafe { write_out(topic_count, graph.topics.len()) }?;
        // SAFETY: `out` is writable and not null, written above (`# Safety` of this function).
        unsafe { write_out(out, Box::into_raw(Box::new(graph))) }
    })
}

/// Take one listing of the nodes the registry knows, without a node of this process: it
/// holds no stream. The count goes to `node_count`; read the entries with
/// `hypha_graph_node`. The caller owns `*out` and releases it with `hypha_graph_destroy`.
/// `*out` is set to null first, so it is null after any error. `InvalidArgument`: a null
/// argument. `Backend`: the registry cannot be read.
///
/// # Safety
/// `out` and `node_count` are null or writable.
#[cfg(feature = "graph")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_graph_snapshot_nodes(
    out: *mut *mut HyphaGraph,
    node_count: *mut usize,
) -> HyphaStatus {
    try_guard("hypha_graph_snapshot_nodes", || {
        // SAFETY: `out` is null or writable (`# Safety` of this function).
        unsafe { write_out(out, std::ptr::null_mut()) }?;
        if node_count.is_null() {
            return Err(HyphaStatus::InvalidArgument);
        }
        let graph = HyphaGraph::of_nodes()?;
        // SAFETY: `node_count` is writable and not null, checked above (`# Safety` of this
        // function).
        unsafe { write_out(node_count, graph.nodes.len()) }?;
        // SAFETY: `out` is writable and not null, written above (`# Safety` of this function).
        unsafe { write_out(out, Box::into_raw(Box::new(graph))) }
    })
}

/// Read node `index` of `graph` into `info`. Its strings stay valid until
/// `hypha_graph_destroy`. `InvalidArgument`: a null argument, or `index` not below the
/// count `hypha_graph_snapshot` gave.
///
/// # Safety
/// `graph` is null or comes from `hypha_graph_snapshot` and is not destroyed. `info` is
/// null or writable.
#[cfg(feature = "graph")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_graph_node(
    graph: *const HyphaGraph,
    index: usize,
    info: *mut HyphaNodeInfo,
) -> HyphaStatus {
    try_guard("hypha_graph_node", || {
        // SAFETY: `graph` is null or a live listing (`# Safety` of this function).
        let graph = unsafe { handle_ref(graph) }?;
        let (name, executable, pid, alive) =
            graph.nodes.get(index).ok_or(HyphaStatus::InvalidArgument)?;
        let entry = HyphaNodeInfo {
            name: name.as_ptr().cast(),
            name_len: name.len(),
            executable: executable.as_ptr().cast(),
            executable_len: executable.len(),
            pid: *pid,
            alive: i32::from(*alive),
        };
        // SAFETY: `info` is null or writable (`# Safety` of this function).
        unsafe { write_out(info, entry) }
    })
}

/// Read stream `index` of `graph` into `info`. Its name stays valid until
/// `hypha_graph_destroy`. `InvalidArgument`: a null argument, or `index` not below the
/// count `hypha_graph_snapshot` gave.
///
/// # Safety
/// `graph` is null or comes from `hypha_graph_snapshot` and is not destroyed. `info` is
/// null or writable.
#[cfg(feature = "graph")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_graph_topic(
    graph: *const HyphaGraph,
    index: usize,
    info: *mut HyphaTopicInfo,
) -> HyphaStatus {
    try_guard("hypha_graph_topic", || {
        // SAFETY: `graph` is null or a live listing (`# Safety` of this function).
        let graph = unsafe { handle_ref(graph) }?;
        let (name, schema_hash, publishers, subscribers) =
            graph.topics.get(index).ok_or(HyphaStatus::InvalidArgument)?;
        let entry = HyphaTopicInfo {
            name: name.as_ptr().cast(),
            name_len: name.len(),
            schema_hash: *schema_hash,
            publishers: *publishers,
            subscribers: *subscribers,
        };
        // SAFETY: `info` is null or writable (`# Safety` of this function).
        unsafe { write_out(info, entry) }
    })
}

/// Release a listing and every string read from it. Passing null is allowed and does
/// nothing.
///
/// # Safety
/// `graph` is null or comes from `hypha_graph_snapshot`, and is not used afterwards.
#[cfg(feature = "graph")]
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_graph_destroy(graph: *mut HyphaGraph) {
    // SAFETY: `graph` is null or a listing this library made with `Box::into_raw`, and the
    // caller gives it up here (`# Safety` of this function).
    drop(unsafe { take_box(graph) });
}

/// Checks that `topic` is a canonical public topic name. `InvalidTopic`: a name the
/// transport would refuse. `InvalidArgument`: a null or non-UTF-8 input.
///
/// # Safety
/// `topic` must point to `topic_len` readable bytes.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn hypha_topic_validate_public_name(
    topic: *const c_char,
    topic_len: usize,
) -> HyphaStatus {
    try_guard("hypha_topic_validate_public_name", || {
        // SAFETY: `topic` is null or points to `topic_len` readable bytes (`# Safety` of this
        // function).
        let topic_str = unsafe { borrow_str(topic, topic_len) }?;
        if !hypha_core::port::is_valid_topic_name(topic_str) {
            return Err(HyphaStatus::InvalidTopic);
        }
        Ok(())
    })
}

/// `len` bytes of text; null is the empty text for a length of zero.
///
/// # Safety
/// `bytes` is null or points to `len` readable bytes.
unsafe fn optional_text<'a>(bytes: *const c_char, len: usize) -> Result<&'a str, HyphaStatus> {
    if len == 0 {
        return Ok("");
    }
    // SAFETY: `bytes` is null or points to `len` readable bytes (`# Safety` of this function).
    unsafe { borrow_str(bytes, len) }
}

/// Encode `message` into `out[..capacity]` and report its byte length in `out_len`.
///
/// # Safety
/// `out` is null or `capacity` writable bytes; `out_len` is null or writable.
unsafe fn write_encoded<T: EncodeInto>(
    message: &T,
    out: *mut u8,
    capacity: usize,
    out_len: *mut usize,
) -> Result<(), HyphaStatus> {
    if out_len.is_null() || (out.is_null() && capacity > 0) {
        return Err(HyphaStatus::InvalidArgument);
    }
    let length = message.encoded_len();
    // SAFETY: `out_len` is null or writable storage for one value (`# Safety` of this function).
    unsafe { write_out(out_len, length) }?;
    if length > capacity {
        return Err(HyphaStatus::TooLarge);
    }
    // SAFETY: `out` is null or points to `length` writable bytes that nothing else touches (`#
    // Safety` of this function).
    let buffer = unsafe { borrow_bytes_mut(out, length) }?;
    message.encode_into(buffer).map(drop).map_err(|_| HyphaStatus::Backend)
}

fn refuse_text(status: HyphaStatus) -> HyphaStatus {
    ::log::error!(target: "hypha", "hypha: node creation refused: the node name or parameter file is not valid text");
    status
}

//! The node of the bridge: its creation, lifecycle, checks and state, and the C wrappers of the
//! bus listings (`hypha_graph_*`).

use std::ptr;
use std::sync::Arc;

use crate::bridge::{DefaultWaitSet, NodeCheck, NodeCreated, NodeStateBytes, Status, Text};
use crate::config::Config;
use crate::waitset::WaitSet;
use hypha_core::message::EncodeInto;
use hypha_node::config::HyphaConfig;
use hypha_node::safe::{self, Error, HyphaNode};
use hypha_node::waitset::configuration::with_default_waitset;

#[cfg(feature = "graph")]
use crate::HyphaStatus;
#[cfg(feature = "graph")]
use crate::boundary::{handle_ref, take_box, try_guard, write_out};
#[cfg(feature = "graph")]
use hypha_node::safe::{ListedNode, ListedServicePort, list_nodes, list_service_ports};
#[cfg(feature = "graph")]
use std::os::raw::c_char;

/// A node of the process on the bus. C++ owns it in a `rust::Box`: dropping the box leaves the
/// bus, as the node's destroy did. The node is shared with the `WaitSet` it owns and with every
/// endpoint made from it, so it outlives the box while one of them lives.
///
/// The C functions that have not moved take the node as `*const HyphaNode`: the data pointer of
/// the `Arc` (see [`node_c_handle`]).
pub(crate) struct Node(Arc<HyphaNode>);

impl Node {
    /// The node of `hypha_node`.
    pub(crate) fn node(&self) -> &HyphaNode {
        &self.0
    }
}

impl Drop for Node {
    fn drop(&mut self) {
        safe::node_destroy(&self.0);
    }
}

/// Join the bus as the node `name`, loading `parameter_file` (empty: none). `name` is
/// `[a-z][a-z0-9_]`, at most 64 bytes, that no live node of another process in the domain
/// holds (`InvalidState`), or a CLI tool name `_hyphacli_` plus a node name (64 bytes in all),
/// which any number of processes may hold. `Backend`: the dead run of its own name cannot be
/// reclaimed.
pub(crate) fn node_create(name: &[u8], parameter_file: &[u8]) -> NodeCreated {
    create(name, parameter_file, None)
}

/// As [`node_create`], sharing `config`, which the caller keeps. A nonempty `parameter_file`
/// must name the file the configuration was loaded from (`InvalidArgument` otherwise, and the
/// log names both files): a process reads one parameter file.
pub(crate) fn node_create_from(name: &[u8], config: &Config, parameter_file: &[u8]) -> NodeCreated {
    create(name, parameter_file, Some(&config.0))
}

fn create(name: &[u8], parameter_file: &[u8], config: Option<&HyphaConfig>) -> NodeCreated {
    // Installed before the arguments are read, so a refusal of one reaches the log.
    hypha_log::install();
    hypha_node::last_error::clear();
    let refused = |status| NodeCreated { status, node: ptr::null_mut() };
    let (Ok(code_name), Ok(file)) =
        (std::str::from_utf8(name), std::str::from_utf8(parameter_file))
    else {
        let reason = "the node name or parameter file is not valid text";
        ::log::error!(target: "hypha", "hypha: node creation refused: {reason}");
        return refused(Status::refused(Error::InvalidArgument, reason));
    };
    let file = (!file.is_empty()).then_some(file);
    match safe::node_create(crate::replay::source(), code_name, file, config) {
        Ok(node) => NodeCreated { status: Status::ok(), node: Box::into_raw(Box::new(Node(node))) },
        Err(error) => refused(Status::recorded(error, "node creation is refused")),
    }
}

/// The name of `node`: `node.name` when the parameter file sets it.
pub(crate) fn node_name(node: &Node) -> Text {
    Text::found(safe::node_name(&node.0).to_owned())
}

/// Whether `node` has not been asked to stop, by `node_shutdown` or by SIGINT or SIGTERM, which
/// stop every node of the process for good.
pub(crate) fn node_ok(node: &Node) -> bool {
    safe::node_ok(&node.0)
}

/// Ask `node` to stop: `node_ok` then reads false.
pub(crate) fn node_shutdown(node: &Node) {
    safe::node_shutdown(&node.0);
}

/// Report the checks of `owner` to `node`: named facts of the application, each with a level
/// and a message, which `~/state` carries in `hypha_msgs/NodeState.checks`. The call replaces
/// the whole set that `owner` reported before; no check removes it. At most 64 checks in all,
/// each name 1 to 128 bytes and each message at most 256 bytes, a longer one cut and ended in
/// `...`. `InvalidArgument`: text that is not UTF-8, an empty or too long name or a level above
/// 3. `TooLarge`: more than 64 checks in all. A refused call changes nothing.
pub(crate) fn node_set_checks(node: &Node, owner: u64, checks: &[NodeCheck]) -> Status {
    hypha_node::last_error::clear();
    let mut rows = Vec::with_capacity(checks.len());
    for check in checks {
        let (Ok(name), Ok(message)) =
            (std::str::from_utf8(&check.name), std::str::from_utf8(&check.message))
        else {
            let reason = "node_set_checks: the text of a check is not UTF-8";
            return Status::refused(Error::InvalidArgument, reason);
        };
        match safe::check_row(name, check.level, message) {
            Ok(row) => rows.push(row),
            Err(error) => return Status::recorded(error, "node_set_checks: a check is refused"),
        }
    }
    safe::node_set_checks(&node.0, owner, rows).map_or_else(
        |error| Status::recorded(error, "node_set_checks: the checks are refused"),
        |()| Status::ok(),
    )
}

/// Judge the required inputs of `node` now and return its state as a ROS 1 serialized
/// `hypha_msgs/NodeState`. It logs and changes nothing. Call it on the thread that runs the
/// node, or while none does.
pub(crate) fn node_state(node: &Node) -> NodeStateBytes {
    let state = safe::node_state(&node.0);
    let mut bytes = vec![0; state.encoded_len()];
    match state.encode_into(&mut bytes) {
        Ok(_) => NodeStateBytes { status: Status::ok(), bytes },
        Err(_) => NodeStateBytes {
            status: Status::refused(Error::Backend, "node_state: the state does not encode"),
            bytes: Vec::new(),
        },
    }
}

/// Open the node's own report on `~/state`; see `hypha_node::safe::node_report_open`. A CLI tool
/// node has none: `InvalidTopic`.
pub(crate) fn node_report_open(node: &Node) -> Status {
    hypha_node::last_error::clear();
    safe::node_report_open(&node.0).map_or_else(
        |error| Status::recorded(error, "the node state report is refused"),
        |()| Status::ok(),
    )
}

/// Publish the state of `node` on its report now; see `hypha_node::safe::node_report_publish`.
/// `Ok` while nobody reads it, and nothing is built or sent then.
pub(crate) fn node_report_publish(node: &Node) -> Status {
    hypha_node::last_error::clear();
    safe::node_report_publish(&node.0).map_or_else(
        |error| Status::recorded(error, "the node state is not sent"),
        |()| Status::ok(),
    )
}

/// The node's `WaitSet`, created on first use. The node owns it and it stays valid as long as
/// the node: the caller borrows it and never adopts it. `waitset` is null unless `status` is
/// `Ok`.
pub(crate) fn node_default_waitset(node: &Node) -> DefaultWaitSet {
    hypha_node::last_error::clear();
    match with_default_waitset(&node.0, |set| ptr::from_ref(set).cast_mut().cast::<WaitSet>()) {
        Ok(waitset) => DefaultWaitSet { status: Status::ok(), waitset },
        Err(error) => DefaultWaitSet {
            status: Status::recorded(error, "the default WaitSet is refused"),
            waitset: ptr::null_mut(),
        },
    }
}

/// The address of the `HyphaNode` of `node`, which the C functions that have not moved take as
/// their node handle. Step 7 of #939 removes it with the last of them.
pub(crate) fn node_c_handle(node: &Node) -> *mut u8 {
    Arc::as_ptr(&node.0).cast_mut().cast()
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

#[cfg(test)]
mod tests;

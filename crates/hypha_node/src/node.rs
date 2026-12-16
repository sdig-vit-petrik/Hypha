//! The session handle a caller holds.

use std::path::Path;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};

use hypha_core::port::NodeKind;

use crate::status::Error;
use crate::timeline::TimeMode;

/// A session on the bus. Opaque to the caller.
///
/// `hypha_node_create` reads two on/off variables, each `1` or `true` for on and `0`,
/// `false` or unset for off, in any letter case; any other value is `InvalidArgument`.
/// `HYPHA_USE_SIM_TIME` puts the node on simulated time, in the replay lockstep.
/// `HYPHA_OPEN_LOOP` takes a node on simulated time out of the lockstep: it then follows
/// `/clock` in an open-loop playback. A node on host time ignores it. A refused
/// parameter file or `[log]` table is `InvalidArgument`, or `InvalidState` for a sink lock
/// another process holds or a second, different `[log]` table. Each `WaitSet` on the node
/// co-owns it, so the node outlives it whatever order (or thread) the caller destroys them
/// in.
pub struct HyphaNode {
    /// The node name: from code, or from the `node.name` parameter.
    pub(crate) name: String,
    /// What the node is, decided from its name at creation.
    pub(crate) kind: NodeKind,
    /// The node's identity in this process, as its endpoints record it.
    pub(crate) id: NodeId,
    pub(crate) parameters: crate::config::HyphaConfig,
    pub(crate) running: AtomicBool,
    /// The node's own execution configuration, created on first use. Released before
    /// `transport` drops the underlying transport node.
    pub(crate) default_waitset: std::sync::Mutex<crate::waitset::WaitSetSlot>,
    /// The source this node was created from. It says where the node's host clocks, its
    /// timeline and the clocks of its simulated-time cycles come from.
    pub(crate) source: &'static dyn crate::timeline::TimelineSource,
    /// Where the node's framework time comes from, and its part in a replay: its own
    /// `/clock` input and its progress publisher. Declared before `transport`, so its
    /// ports drop before the transport node.
    pub(crate) timeline: Box<dyn crate::timeline::Timeline>,
    /// The node's own report on `~/state`, once opened (`node_report_open`). Declared before
    /// `transport`, so its publisher drops before the transport node.
    pub(crate) state_report: std::sync::Mutex<Option<crate::publisher::HyphaPublisher>>,
    /// Committed cycles of this node. A node with a clock driver runs no other cycle.
    pub(crate) committed_cycles: std::sync::atomic::AtomicUsize,
    /// The snapshots of every cycle of this node, for `~/state`.
    pub(crate) cycle_list: std::sync::Arc<crate::cycle::CycleList>,
    /// True while a committed cycle of this node drives `/clock`.
    pub(crate) drives_clock: std::sync::atomic::AtomicBool,
    pub(crate) schema: crate::schema::SchemaState,
    /// The `[log] slow_callback_ms` of the parameter file: the budget of every callback of
    /// this node, 0 for no warning line. `None` leaves each callback its own default
    /// (`hypha_core::dispatch::callback_budget`).
    pub(crate) slow_callback_ms: Option<u32>,
    /// The turns that every `WaitSet` of this node has run to their tick. The tests that count
    /// wake-ups read it ([`crate::safe::waitset_turns`]); no clock is read for it.
    pub(crate) turns: std::sync::atomic::AtomicU64,
    /// The checks the application reports about itself, for `~/state`.
    pub(crate) checks: std::sync::Mutex<crate::node_checks::NodeChecks>,
    /// Set once by [`node_destroy`]: the node has left the bus. Every publisher of the node
    /// holds a share and sends nothing afterwards (#97).
    pub(crate) left: std::sync::Arc<AtomicBool>,
    /// In the lockstep, the host send time of the newest `/clock` sample the node read; zero
    /// before the first, and outside the lockstep. A cycle input takes only samples sent
    /// before it: a step reads what was sent before the `/clock` sample of its round.
    pub(crate) visible_before: Arc<std::sync::atomic::AtomicU64>,
    /// The samples the node's own publishers have sent: every publisher of the application
    /// and of its cycles, not the framework's. Its replay progress reports the count.
    pub(crate) sent_samples: Arc<std::sync::atomic::AtomicU64>,
    /// The graph epoch the node last handled.
    pub(crate) graph_seen: std::sync::atomic::AtomicU64,
    /// Declared last so every port owned by `HyphaNode` drops before the transport node.
    pub(crate) transport: crate::backend::Transport,
}

/// A node's identity in this process. Never reused while the process lives, unlike the
/// node's address, which a later node may take after the first is freed.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(u64);

impl NodeId {
    /// A new identity, unique in the process.
    fn next() -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(1);
        Self(NEXT.fetch_add(1, Ordering::Relaxed))
    }
}

/// The `node.name` parameter, or `None` when the file does not set it.
pub(crate) fn configured_node_name(
    parameters: &hypha_core::parameters::Parameters,
) -> Result<Option<&str>, Error> {
    match parameters.value("node.name") {
        None => Ok(None),
        Some(hypha_core::parameters::ParamValue::Text(text)) => Ok(Some(text.as_str())),
        Some(_) => {
            log::error!(target: "hypha", "hypha: the parameter node.name must be text");
            Err(Error::InvalidArgument)
        }
    }
}

/// Refuse a name that is neither a node name nor a CLI tool name.
pub(crate) fn check_node_name(node_name: &str) -> Result<(), Error> {
    let is_valid_name =
        hypha_core::port::is_cli_node_name(node_name) || hypha_core::port::is_node_name(node_name);
    if !is_valid_name {
        log::error!(target: "hypha", "hypha: '{node_name}' is not a node name: use [a-z][a-z0-9_], at most {} characters, \
                 or {}<name> for a CLI tool", hypha_core::port::MAX_NODE_NAME_LENGTH, hypha_core::port::CLI_NODE_PREFIX);
        return Err(Error::InvalidArgument);
    }
    Ok(())
}

/// The node name: the `node.name` parameter when the file sets it, else the name from
/// code. Refuses an invalid name, and one an alive node of another process in this
/// domain holds; a CLI tool name is never held.
fn effective_node_name(
    code_name: &str,
    parameters: &hypha_core::parameters::Parameters,
) -> Result<String, Error> {
    let node_name = configured_node_name(parameters)?.unwrap_or(code_name);
    check_node_name(node_name)?;
    if NodeKind::of_name(node_name) == NodeKind::CliTool {
        return Ok(node_name.to_string());
    }
    // A node of this process can stay in the registry until its last port is
    // released, so the check looks at other processes only.
    let own_pid = i32::try_from(std::process::id()).unwrap_or(i32::MAX);
    let registered = crate::backend::list_nodes().map_err(Error::from)?;
    let name_is_taken = registered
        .iter()
        .any(|node| node.is_alive && node.pid != own_pid && node.name == node_name);
    if name_is_taken {
        log::error!(target: "hypha", "hypha: an alive node called '{node_name}' already runs in this domain");
        return Err(Error::InvalidState);
    }
    Ok(node_name.to_string())
}

fn log_error(cause: &hypha_log::LogError) -> Error {
    match cause {
        hypha_log::LogError::InvalidArgument(_) => Error::InvalidArgument,
        hypha_log::LogError::InvalidState(_) => Error::InvalidState,
        // COVERAGE: the engine gives `ResourceLimit` only when it registers a module, and the
        // preparation and the commit of a `[log]` table register none; the arm keeps the match
        // complete and would refuse the node with `ResourceLimit`.
        hypha_log::LogError::ResourceLimit => Error::ResourceLimit,
    }
}

impl HyphaNode {
    /// The host clocks of this node, from its timeline source. Every read of the monotonic
    /// or the wall clock in `hypha_node` and `hypha_replay` goes through it, or through a
    /// copy an endpoint took at its creation.
    #[must_use]
    pub fn host_clock(&self) -> &'static dyn crate::timeline::HostClock {
        self.source.host_clock()
    }

    /// True while the node has not been asked to stop, by `hypha_node_shutdown` or by
    /// a SIGINT or SIGTERM of the process.
    pub(crate) fn is_running(&self) -> bool {
        self.running.load(Ordering::Acquire) && !crate::process_stop::stop_requested()
    }

    /// True when this node's timers and cycles run on simulated time: its own `/clock`,
    /// or a clock the process was put on.
    pub(crate) fn on_sim_time(&self) -> bool {
        self.uses_sim_time() || hypha_time::is_sim_time()
    }

    /// True when the node runs on its own `/clock` (`HYPHA_USE_SIM_TIME`).
    pub(crate) fn uses_sim_time(&self) -> bool {
        self.timeline.mode() != TimeMode::Host
    }

    /// On simulated time in an open-loop playback (`HYPHA_OPEN_LOOP=1`): the node
    /// reports no progress, so no player or node waits for it, it holds no event for
    /// another node's report, and a replay input that lost samples is warned of instead of
    /// failing the run.
    pub(crate) fn open_loop(&self) -> bool {
        self.timeline.mode() == TimeMode::OpenLoop
    }

    /// Resolves a topic name: `~/x` becomes `/<node>/x`.
    ///
    ///
    /// A CLI tool node has no `~/` names: every process of the tool holds its name.
    pub(crate) fn resolve_name(&self, name: &str) -> Result<String, Error> {
        let is_node_scoped = name.starts_with('~');
        let scoped_name_of_cli_node = is_node_scoped && self.kind == NodeKind::CliTool;
        if scoped_name_of_cli_node {
            log::error!(target: "hypha", "hypha: '{name}' is refused: the CLI tool node '{}' has no `~/` names", self.name);
            return Err(Error::InvalidTopic);
        }
        hypha_core::port::resolve_node_name(name, &self.name).map_err(Error::from)
    }
}

/// The prepared configuration when the caller gave one, else one loaded from `parameter_file`.
fn node_config(
    parameter_file: Option<&str>,
    prepared: Option<&crate::config::HyphaConfig>,
) -> Result<crate::config::HyphaConfig, Error> {
    let Some(config) = prepared else {
        return crate::config::load_config(parameter_file);
    };
    let same_path = parameter_file
        .is_none_or(|path| config.parameter_file.as_deref().and_then(Path::to_str) == Some(path));
    if !same_path {
        let loaded = config
            .parameter_file
            .as_deref()
            .map_or_else(|| "no file".to_owned(), |path| format!("'{}'", path.display()));
        let given = parameter_file.unwrap_or_default();
        log::error!(target: "hypha", "hypha: node creation refused: the configuration was loaded from {loaded}, not '{given}'");
        return Err(Error::InvalidArgument);
    }
    Ok(config.clone())
}

/// What the node is: an application or a CLI tool.
#[must_use]
pub fn node_kind(node: &HyphaNode) -> NodeKind {
    node.kind
}

/// The node name: the `node.name` parameter when the parameter file sets it, else the
/// name the node was created with.
#[must_use]
pub fn node_name(node: &HyphaNode) -> &str {
    &node.name
}

/// Create a node called `name`. `config` supplies the parameters; `parameter_file` must
/// then name its file. Without `config` the node loads `parameter_file`, or no file.
///
/// `HYPHA_USE_SIM_TIME=1` alone puts the node in the replay lockstep;
/// `HYPHA_OPEN_LOOP=1` with it is a ROS-style open-loop playback (#102). `HYPHA_MLOCK=1`
/// locks the process's memory first (`mlockall`, #590).
///
/// `source` is the node's timeline source: it opens the node's timeline and supplies its host
/// clocks and the clocks of its simulated-time cycles. One process should give all its nodes
/// one source: the simulated clock of `hypha_time` is still the process's own, so a second
/// source gets no clock of its own.
///
/// # Errors
/// `InvalidArgument` for an invalid name, file, parameter, `HYPHA_USE_SIM_TIME`,
/// `HYPHA_OPEN_LOOP` or `HYPHA_MLOCK`, for `HYPHA_MLOCK=1` where the system refuses the
/// lock;
/// `InvalidState` for a name an alive node holds; the transport's error otherwise.
pub fn node_create(
    source: &'static dyn crate::timeline::TimelineSource,
    name: &str,
    parameter_file: Option<&str>,
    config: Option<&crate::config::HyphaConfig>,
) -> Result<Arc<HyphaNode>, Error> {
    hypha_log::install();
    let config = node_config(parameter_file, config)?;
    let parameters = &*config;
    let parameter_path = config.parameter_file.as_deref();
    let mode = source.mode()?;
    lock_memory_when_asked()?;
    let node_name = effective_node_name(name, parameters)?;
    let slow_callback_ms = parameters.log_table().and_then(hypha_log::slow_callback_ms);
    let clock = source.host_clock();
    let pace = if clock.sleeps() {
        crate::backend::waitset::Pace::Host
    } else {
        crate::backend::waitset::Pace::Manual
    };
    let steady = crate::backend::Steady::new(move || clock.steady());
    let transport = crate::backend::Transport::with_clock(&node_name, steady, pace).map_err(|cause| {
        log::error!(target: "hypha", "hypha: node creation refused: the transport node '{node_name}' cannot be opened: {cause:?}");
        Error::from(cause)
    })?;
    let visible_before = Arc::<std::sync::atomic::AtomicU64>::default();
    let setup = crate::timeline::NodeSetup {
        transport: &transport,
        visible_before: &visible_before,
        clock,
    };
    let timeline = source.open(mode, &setup)?;
    // Prepared here, not above: a prepared configuration holds the log's prepare gate
    // until it is committed, and the steps before this line wait on other processes.
    let prepared_log = match (parameters.log_table(), parameter_path) {
        (Some(table), Some(file)) => match hypha_log::prepare(table, Path::new(file)) {
            Ok(prepared) => Some(prepared),
            // The log engine names the refusal itself.
            Err(cause) => return Err(log_error(&cause)),
        },
        _ => None,
    };
    if let Some(prepared) = prepared_log
        && let Err(cause) = hypha_log::commit(prepared)
    {
        // COVERAGE: the commit fails only when another thread of this process commits a
        // different `[log]` table between this node's preparation and its commit, and the
        // preparation holds the log's gate against that; the node would then be refused with
        // `InvalidState`.
        log::error!(target: "hypha", "hypha: {cause}");
        return Err(log_error(&cause));
    }
    for replaced in parameters.overrides() {
        log::debug!(
            target: "hypha",
            "hypha: {} from {} overrides {}",
            replaced.key,
            replaced.winner.display(),
            replaced.overridden.display()
        );
    }
    // A key ignored in code is logged where it is ignored; one the file lists is logged
    // here, after the log commit.
    for listed in parameters.ignored().iter().filter(|entry| entry.listed_in_file) {
        log::info!(target: "hypha", "hypha: parameter '{}' is not read on purpose: {}", listed.key, listed.reason);
    }
    let node = HyphaNode {
        kind: NodeKind::of_name(&node_name),
        id: NodeId::next(),
        name: node_name,
        parameters: config,
        running: AtomicBool::new(true),
        default_waitset: std::sync::Mutex::new(crate::waitset::WaitSetSlot::Absent),
        source,
        timeline,
        state_report: std::sync::Mutex::new(None),
        committed_cycles: std::sync::atomic::AtomicUsize::new(0),
        cycle_list: std::sync::Arc::default(),
        drives_clock: std::sync::atomic::AtomicBool::new(false),
        schema: crate::schema::SchemaState::default(),
        slow_callback_ms,
        turns: std::sync::atomic::AtomicU64::new(0),
        checks: std::sync::Mutex::default(),
        left: std::sync::Arc::default(),
        visible_before,
        sent_samples: Arc::default(),
        graph_seen: std::sync::atomic::AtomicU64::new(transport.graph_epoch()),
        transport,
    };
    node.timeline.start(&node)?;
    // Only cycles take part in the replay: a cycle's commit opens the progress publisher
    // (`cycle/registration.rs`), so a node with only plain callbacks is on no one's list.
    hypha_sys::signal::install();
    Ok(Arc::new(node))
}

/// Lock the memory of the process when `HYPHA_MLOCK` is on. A deployment switch, not a
/// parameter: the same file runs on a host that may not lock memory. A refusal fails the
/// creation with `InvalidArgument` and the system's error.
fn lock_memory_when_asked() -> Result<(), Error> {
    let asked = hypha_core::parameters::switch_from_env("HYPHA_MLOCK")
        .map_err(|cause| crate::last_error::refuse(Error::InvalidArgument, &cause))?;
    // COVERAGE: no test sets HYPHA_MLOCK=1: `mlockall` with `MCL_FUTURE` would pin every page
    // the test process maps later, and it is refused only past RLIMIT_MEMLOCK without
    // CAP_IPC_LOCK.
    if !asked {
        return Ok(());
    }
    hypha_sys::lock_memory().map_err(|cause| {
        let reason = format!(
            "HYPHA_MLOCK=1: the memory cannot be locked: {cause}; the limit RLIMIT_MEMLOCK or \
             the capability CAP_IPC_LOCK must cover the process and its shared-memory pools"
        );
        log::error!(target: "hypha", "hypha: {reason}");
        crate::last_error::refuse(Error::InvalidArgument, &reason)
    })
}

/// Stop `node` and release its default `WaitSet`, with its cycles and every registration
/// context; its publishers refuse every later loan and send with `InvalidState`.
/// Simulated time outlives the node, so the other nodes keep their clock.
pub fn node_destroy(node: &HyphaNode) {
    node.running.store(false, Ordering::Release);
    node.left.store(true, Ordering::Release);
    // The default `WaitSet` owns a share of the node, so it goes first.
    let default_waitset = crate::locked(&node.default_waitset).close();
    drop(default_waitset);
}

/// True while the node has not been asked to stop, by [`node_shutdown`] or by a SIGINT
/// or SIGTERM of the process.
#[must_use]
pub fn node_ok(node: &HyphaNode) -> bool {
    node.is_running()
}

/// Ask the node to stop. A `WaitSet` of the process that waits is woken, to see it.
pub fn node_shutdown(node: &HyphaNode) {
    node.running.store(false, Ordering::Release);
    hypha_sys::bell::ring_all(false);
}

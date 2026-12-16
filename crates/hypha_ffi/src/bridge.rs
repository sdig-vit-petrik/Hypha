//! The `cxx` bridge: every call that C++ makes into the node runtime without the C ABI (#939).
//!
//! This is the one bridge module of the crate. `cxx` 1.0.206 refuses a type alias in an
//! `extern "Rust"` block, so two bridge modules cannot share an opaque type, and every later
//! step adds to this file. It holds declarations only: each function is an adapter of its topic
//! module (`clock.rs`, `log.rs`, ...) or a function of `hypha_node::safe` that needs none.
//! `build.rs` generates the C++ half and the id of the build (`build_id`); the rules of the
//! functions are in `AGENTS.md`.

#![expect(unreachable_pub, reason = "the bridge macro declares its shared types `pub`")]
#![expect(
    clippy::multiple_unsafe_ops_per_block,
    reason = "the bridge macro puts the arguments of a call into one `unsafe` block"
)]

#[cfg(feature = "replay")]
use crate::clock::{clock_advance_sim_time, clock_enable_sim_time, clock_set_sim_time};
use crate::config::{
    Config, config_check_unread, config_create, config_ignore, config_key_hint, config_list_len,
    config_list_value, config_resolve_key, config_unread_keys, config_value,
    param_validate_nonempty, param_validate_number, topic_validate_public_name,
};
use crate::config::{node_config, param_topic};
use crate::lifecycle::lifecycle_end;
use crate::log::{log_enabled, log_module_register, log_write};
use crate::node::{
    Node, node_c_handle, node_create, node_create_from, node_default_waitset, node_name, node_ok,
    node_report_open, node_report_publish, node_set_checks, node_shutdown, node_state,
};
use crate::waitset::{
    WaitSet, waitset_attach_timer, waitset_detach, waitset_done, waitset_next,
    waitset_request_failure, waitset_request_stop,
};
#[cfg(feature = "replay")]
use hypha_node::safe::clock_disable_sim_time;
use hypha_node::safe::{clock_is_sim_time, clock_now_nanos, clock_steady_now_nanos};

include!(concat!(env!("OUT_DIR"), "/bridge_id.rs"));

/// The id of the build that made this library: a hash of the generated C++ half. The SDK holds
/// the same hash from `bridge_id.h`, so a library from another build is refused.
fn build_id() -> u64 {
    BRIDGE_ID
}

#[cxx::bridge(namespace = "hypha::bridge")]
mod ffi {
    /// The result of a call that can fail: the code of a `HyphaStatus` (0 is `Ok`) and, for a
    /// refusal, the reason.
    struct Status {
        /// A `HyphaStatus` code.
        code: i32,
        /// Why the call was refused; empty for `Ok`.
        reason: String,
    }

    /// The module that `log_module_register` registered; `id` is 0 unless `status` is `Ok`.
    struct LogModule {
        status: Status,
        id: u32,
    }

    /// The text a call returns: `text` is empty unless `status` is `Ok`.
    struct Text {
        status: Status,
        text: String,
    }

    /// What `config_create` made: `config` is null unless `status` is `Ok`. The caller owns the
    /// configuration and adopts it into a `rust::Box` (`hypha::bridge::adopt`).
    struct ConfigCreated {
        status: Status,
        config: *mut Config,
    }

    /// The type of a stored parameter value.
    #[derive(Debug, PartialEq, Eq)]
    enum ConfigKind {
        Bool,
        Int,
        Float,
        Text,
    }

    /// A stored parameter value, unconverted. Only the field of `kind` is meaningful, and
    /// only when `status` is `Ok`; the others are zero or empty.
    struct ConfigValue {
        status: Status,
        kind: ConfigKind,
        bool_value: bool,
        int_value: i64,
        float_value: f64,
        text: String,
    }

    /// The length of a list: `len` is 0 unless `status` is `Ok`.
    struct ConfigLen {
        status: Status,
        len: usize,
    }

    /// The numeric constraints of `param_validate_number`. A range includes both endpoints.
    #[derive(Debug)]
    enum NumberKind {
        /// Refuse NaN and infinity.
        Finite,
        /// Require a finite value greater than zero.
        Positive,
        /// Require a finite value between finite, ordered bounds.
        Range,
        /// Require a finite value of at least zero.
        NonNegative,
        /// Require a finite value less than zero.
        Negative,
        /// Require a finite value of at most zero.
        NonPositive,
    }

    /// What `node_create` made: `node` is null unless `status` is `Ok`. The caller owns the node
    /// and adopts it into a `rust::Box` (`hypha::bridge::adopt`); dropping the box leaves the
    /// bus.
    struct NodeCreated {
        status: Status,
        node: *mut Node,
    }

    /// One check of `node_set_checks`: the name and the message are bytes that must be UTF-8,
    /// so that a text that is not is refused with a status instead of thrown. `level` is 0
    /// `OK`, 1 `WARN`, 2 `ERROR`, 3 `STALE`, the levels of `diagnostic_msgs`.
    struct NodeCheck {
        name: Vec<u8>,
        level: u8,
        message: Vec<u8>,
    }

    /// The state of a node, a ROS 1 serialized `hypha_msgs/NodeState`: `bytes` is empty unless
    /// `status` is `Ok`.
    struct NodeStateBytes {
        status: Status,
        bytes: Vec<u8>,
    }

    /// The `WaitSet` that a node owns: `waitset` is null unless `status` is `Ok`. It stays valid
    /// as long as the node; the caller borrows it and never adopts it.
    struct DefaultWaitSet {
        status: Status,
        waitset: *mut WaitSet,
    }

    /// Whether a port subscribes (its topic is in the `[ports.inputs.<name>]` table) or
    /// publishes (`[ports.outputs.<name>]`).
    #[derive(Debug)]
    enum PortDirection {
        Input,
        Output,
    }

    /// What an unset or empty topic of a port means.
    #[derive(Debug)]
    enum TopicRule {
        /// The topic must be set and non-empty: the endpoint cannot be switched off.
        Required,
        /// An unset topic or `topic = ""` gives a disabled endpoint: empty text.
        Optional,
    }

    /// The step of the lifecycle that a failure ended.
    #[derive(Debug, PartialEq, Eq)]
    enum LifecyclePhase {
        /// The command-line arguments.
        Arguments = 0,
        /// Reading the parameter file.
        ConfigurationLoading = 1,
        /// Building the application object.
        ApplicationConstruction = 2,
        /// Joining the bus.
        NodeCreation = 3,
        /// The application's setup.
        Setup = 4,
        /// Committing the cycles.
        CycleStart = 5,
        /// Looking for parameters that nothing read.
        ConfigurationCheck = 6,
        /// Publishing the node's report.
        NodeReport = 7,
        /// The application's started step.
        Started = 8,
        /// The run loop.
        Run = 9,
    }

    /// What ended the lifecycle.
    #[derive(Debug, PartialEq, Eq)]
    enum LifecycleFailure {
        /// A configuration error escaped a phase.
        ConfigError = 0,
        /// Any other error escaped a phase.
        Exception = 1,
        /// The application asked for its run to fail, with a reason.
        FailRun = 2,
        /// The application asked for its run to fail with a configuration error.
        FailRunConfiguration = 3,
        /// The run returned; the status of `lifecycle_end` tells how.
        RunEnded = 4,
        /// The arguments are wrong.
        Usage = 5,
    }

    /// How a process ends: `exit` and `restart` are meaningful only when `status` is `Ok`.
    struct LifecycleEnd {
        status: Status,
        exit: i32,
        restart: bool,
    }

    /// The registration that `waitset_attach_timer` made: `id` is 0 unless `status` is `Ok`.
    struct Attached {
        /// The result of the attach.
        status: Status,
        /// The registration id.
        id: u64,
    }

    /// The kind of a work item of a run.
    #[derive(Debug, PartialEq, Eq)]
    enum WorkKind {
        /// No item: the call was refused.
        None,
        /// One sample of a subscription (a `testing` build only).
        Sample,
        /// One due period of a timer.
        Timer,
        /// The run is over: `Work::report` tells how.
        End,
        /// One step of a cycle.
        Step,
    }

    /// Why a run returned.
    #[derive(Debug, PartialEq, Eq)]
    enum RunReason {
        /// The application asked for the stop.
        Stopped,
        /// Building the native attachments failed. No callback ran.
        SetupFailed,
        /// The run failed after it started.
        RuntimeFailed,
        /// A bounded run reached its time limit. The application asked for no stop.
        Deadline,
    }

    /// The time observed for one cycle step. The flags are false in a replay step and in a
    /// triggered step unless said otherwise.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct CycleTime {
        /// The time the timer was scheduled to fire: simulated time under simulated time, else
        /// the monotonic host clock. Not a wall-clock stamp.
        scheduled_nanos: i64,
        /// Framework time at entry to the SDK callback, which every frame the step sends
        /// carries. A replay step under simulated time takes its deadline.
        callback_start_nanos: i64,
        /// Host monotonic time used to evaluate binding ages.
        capture_steady_nanos: i64,
        /// Time between the previous step and this one: the monotonic clock's difference on
        /// host time, the simulated clock's under simulated time.
        elapsed_nanos: i64,
        /// Periods that passed since the previous step without a step: 0 when the step is on
        /// time, in a replay step and in a triggered step.
        missed_periods: u64,
        /// True when elapsed time is present.
        has_elapsed: bool,
        /// True when a triggered step runs at the deadline the cycle asked for: no sample, and
        /// no trigger reads stale because of it.
        at_deadline: bool,
        /// True when a triggered step runs on a ring of the cycle's bell: no sample, and no
        /// trigger reads stale because of it.
        at_bell: bool,
        /// Header stamp of this iteration, in nanoseconds since the Unix epoch. Framework time
        /// under simulated time, otherwise wall time.
        message_stamp_nanos: i64,
        /// True when a `RosTime` can hold the stamp. False also when the wall clock reads
        /// before the Unix epoch; the step still runs, so the caller checks the flag.
        message_stamp_valid: bool,
    }

    /// How a run ended.
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    struct RunReport {
        /// Why the run returned.
        reason: RunReason,
        /// A `HyphaStatus` code. Zero when the run stopped as requested.
        status: i32,
        /// The registration the failure belongs to. Zero when it belongs to none.
        attachment: u64,
        /// Callbacks that ran longer than 10 ms of host monotonic time. Each is logged at most
        /// once per 1 s warning interval.
        slow_callbacks: u64,
    }

    /// One item that `waitset_next` hands out, plain values only: the call runs every turn of
    /// a node. Only the parts of its `kind` are filled; the others are zero.
    struct Work {
        /// A `HyphaStatus` code; 0 is `Ok`. Another code is a refusal and every other field is
        /// zero. The reason is not carried: the run loop reports the code.
        status: i32,
        /// What the item is; never `None` after a call that returned `Ok`.
        kind: WorkKind,
        /// The registration the item belongs to. Zero for `End`.
        attachment: u64,
        /// Names the item for `waitset_done`. Zero for `End`.
        token: u64,
        /// `Sample`: the address of the sample, a `HyphaDelivery` that stays at that address and
        /// holds its payload until `waitset_done` for `token`. Null for any other kind.
        sample: *const u8,
        /// `Timer`: the periods missed since the previous call, 0 on time.
        missed_periods: u64,
        /// `Step`: the cycle the step belongs to, the id `hypha_cycle_create` wrote.
        cycle: u64,
        /// `Step`: the time of the step. `token` names the step in the image and emission
        /// calls until `waitset_done`.
        step_time: CycleTime,
        /// `End`: how the run ended.
        report: RunReport,
    }

    // No declaration names `Box<Config>`, so this makes `cxx` emit `rust::Box<Config>` and its
    // drop glue, which the C++ SDK adopts a created configuration into.
    impl Box<Config> {}
    // The same for the node, which C++ adopts a created node into.
    impl Box<Node> {}

    extern "Rust" {
        /// A parameter configuration, loaded from a file or empty. It is the type of the
        /// configuration of a node as well; see `node_config`.
        type Config;
        /// A node on the bus. C++ owns it in a `rust::Box`, and dropping the box leaves the bus.
        /// It is shared with the `WaitSet` it owns and with every endpoint made from it, so it
        /// outlives the box while one of them lives.
        type Node;
        /// A `WaitSet` that a node owns. C++ borrows it and never owns it.
        type WaitSet;

        /// The id of the build that made the library.
        fn build_id() -> u64;

        /// Framework time in nanoseconds since the Unix epoch (UTC), simulated while simulated
        /// time is enabled. Inside a cycle step it is the time of the step.
        fn clock_now_nanos() -> i64;
        /// The host monotonic clock in nanoseconds. It never follows simulated time.
        fn clock_steady_now_nanos() -> i64;
        /// Whether the active clock is simulated.
        fn clock_is_sim_time() -> bool;
        /// Enable simulated time at `initial_nanos`. `InvalidArgument` when it is negative.
        #[cfg(feature = "replay")]
        fn clock_enable_sim_time(initial_nanos: i64) -> Status;
        /// Disable simulated time and restore the UTC wall clock.
        #[cfg(feature = "replay")]
        fn clock_disable_sim_time();
        /// Set the simulated clock. `InvalidArgument` when it is off or `nanos` is negative.
        #[cfg(feature = "replay")]
        fn clock_set_sim_time(nanos: i64) -> Status;
        /// Advance the simulated clock. `InvalidArgument` when it is off or the span is negative.
        #[cfg(feature = "replay")]
        fn clock_advance_sim_time(delta_nanos: i64) -> Status;

        /// Register a module by name; the same name gives the same id. `InvalidArgument` for a
        /// name that is not 1 to 64 bytes of `A-Z a-z 0-9 _ /`; `ResourceLimit` for a new name
        /// once 256 modules exist.
        fn log_module_register(name: &[u8]) -> LogModule;
        /// Whether a line at `level` (a `HyphaLogLevel` value) on `module` reaches a target. An
        /// unknown module and an unknown level read as disabled.
        fn log_enabled(module: u32, level: u32) -> bool;
        /// Write one line. The text need not be UTF-8; a message above 16 KiB is cut. An
        /// unknown level is `InvalidArgument`; every other line is `Ok`, also one that no target
        /// takes. A refused line is counted.
        fn log_write(module: u32, level: u32, text: &[u8]) -> Status;

        /// Load a parameter file without joining the bus; an empty name makes an empty
        /// configuration. `InvalidArgument` for a file that cannot be read or is refused
        /// (the log has the cause) and for a name that is not UTF-8.
        fn config_create(parameter_file: &[u8]) -> ConfigCreated;
        /// The keys under `prefix` (all for an empty one) that nothing read and nothing
        /// ignored, sorted and joined by a newline. `node.name` is not unread.
        fn config_unread_keys(config: &Config, prefix: &[u8]) -> Text;
        /// `Ok` when every key was read or ignored. Else `InvalidArgument` and the reason
        /// `unread parameter(s): a, b`. Nothing is marked as read and nothing is logged.
        fn config_check_unread(config: &Config) -> Status;
        /// Where `key`, which the configuration does not set, is set instead: `found in
        /// [height_filter]` or `found at the top level`. Empty text for nowhere. Nothing is
        /// marked as read.
        fn config_key_hint(config: &Config, key: &[u8]) -> Text;
        /// Mark `key`, a key, a table or a list entry (`sensors[0].rate`), as set on purpose and
        /// not read, for `reason`; it and every key under it leave `config_unread_keys`, logged
        /// once at info. A key the configuration does not set is accepted. False for an empty
        /// key or reason or text that is not UTF-8.
        fn config_ignore(config: &Config, key: &[u8], reason: &[u8]) -> bool;
        /// The file name that the text parameter `key` holds, resolved against the directory of
        /// the file that wrote it. `InvalidArgument` for a key that names no text value or an
        /// empty one. Marks `key` as read.
        fn config_resolve_key(config: &Config, key: &[u8]) -> Text;
        /// The scalar parameter `name`, unconverted. `NotAvailable` when none has that name;
        /// `InvalidArgument` for a list or text that is not UTF-8.
        fn config_value(config: &Config, name: &[u8]) -> ConfigValue;
        /// The number of elements of the list `name`. `NotAvailable` when none has that name;
        /// `InvalidArgument` for a scalar or text that is not UTF-8.
        fn config_list_len(config: &Config, name: &[u8]) -> ConfigLen;
        /// Element `index` of the list `name`, or its `field` when the element is a table
        /// (an empty `field` is the element itself). `NotAvailable` for no such list, index or
        /// field; `InvalidArgument` for a table read with an empty `field`.
        fn config_list_value(
            config: &Config,
            name: &[u8],
            index: usize,
            field: &[u8],
        ) -> ConfigValue;
        /// Whether `value` meets `constraint`. The bounds are read only for `Range`. NaN and
        /// infinity are always refused, as is an unknown constraint.
        fn param_validate_number(
            value: f64,
            constraint: NumberKind,
            minimum: f64,
            maximum: f64,
        ) -> bool;
        /// Whether `value` is at least one byte of UTF-8 text.
        fn param_validate_nonempty(value: &[u8]) -> bool;
        /// Whether `topic` is a canonical public topic name; text that is not UTF-8 is not.
        fn topic_validate_public_name(topic: &[u8]) -> bool;

        /// Create a node called `name`: `[a-z][a-z0-9_]`, at most 64 bytes, that no live node of
        /// another process in the domain holds (`InvalidState`), or a CLI tool name `_hyphacli_`
        /// plus a node name (64 bytes in all), which any number of processes may hold. It
        /// loads `parameter_file`, or none when it is empty. `InvalidArgument` for a name or file
        /// that is not UTF-8. `Backend`: the dead run of its own name cannot be reclaimed.
        fn node_create(name: &[u8], parameter_file: &[u8]) -> NodeCreated;
        /// As `node_create`, with the parameters of `config`, which the caller keeps. A
        /// nonempty `parameter_file` must name the file the configuration was loaded from
        /// (`InvalidArgument` otherwise, and the log names both files): a process reads one
        /// parameter file.
        fn node_create_from(name: &[u8], config: &Config, parameter_file: &[u8]) -> NodeCreated;
        /// The name of the node: `node.name` when the parameter file sets it.
        fn node_name(node: &Node) -> Text;
        /// Whether the node has not been asked to stop, by `node_shutdown` or by SIGINT or
        /// SIGTERM, which stop every node of the process for good.
        fn node_ok(node: &Node) -> bool;
        /// Ask the node to stop: `node_ok` then reads false.
        fn node_shutdown(node: &Node);
        /// Report the checks of `owner` to the node: named facts of the application, each with a
        /// level and a message, which `~/state` carries in `hypha_msgs/NodeState.checks`. A check
        /// at `ERROR` or `STALE` makes the state of the node `DEGRADED`, as a required input that
        /// is not ok does; `WARN` and `OK` show and change nothing else. The call replaces the
        /// whole set that `owner` reported before; no check removes it. An owner is any number
        /// its caller picks and keeps (`hypha::DiagnosticUpdater` uses its own address); owners do
        /// not see each other's checks, and a name may repeat. At most 64 checks in all, each name
        /// 1 to 128 bytes and each message at most 256 bytes, a longer one cut and ended in
        /// `...`. `InvalidArgument`: text that is not UTF-8, an empty or too long name or a level
        /// above 3. `TooLarge`: more than 64 checks in all. A refused call changes nothing.
        fn node_set_checks(node: &Node, owner: u64, checks: &[NodeCheck]) -> Status;
        /// Judge the required inputs of the node now and return its state. It logs and changes
        /// nothing. Call it on the thread that runs the node, or while none does.
        fn node_state(node: &Node) -> NodeStateBytes;
        /// Open the node's own report on `~/state`. A second call keeps the open report.
        /// `InvalidTopic` for a CLI tool node, which has none.
        fn node_report_open(node: &Node) -> Status;
        /// Publish the state of the node on its report now: `Ok` when sent, and when nobody
        /// reads it, then nothing is built or sent. `InvalidState` before `node_report_open`.
        fn node_report_publish(node: &Node) -> Status;
        /// The configuration of the node, which it shares with its caller. It lives as long as
        /// the node.
        fn node_config(node: &Node) -> &Config;
        /// The `WaitSet` of the node, created on first use. `waitset` is valid as long as the
        /// node. `InvalidState` while a Rust owner holds it.
        fn node_default_waitset(node: &Node) -> DefaultWaitSet;
        /// The `HyphaNode` of `node` as a raw pointer, which the C calls that have not moved take
        /// as their node handle. Step 7 of #939 removes it with the last of them.
        fn node_c_handle(node: &Node) -> *mut u8;
        /// The topic of port `name`, as written, from the parameter file of the node. `Required`
        /// refuses an unset topic with `NotAvailable` and `topic = ""` with `InvalidArgument`;
        /// `Optional` gives empty text for both. `InvalidArgument`: an empty name, text that is
        /// not UTF-8 or an entry that is not a table with a text `topic`. `InvalidTopic`: an
        /// invalid topic or a subscription pattern (`/*/state`).
        fn param_topic(node: &Node, direction: PortDirection, name: &[u8], rule: TopicRule)
        -> Text;

        /// Decide how a process ends after `failure` ended `phase`, and log the error that
        /// escaped a phase (`node failed in <phase>: <what>`, at level error, module `hypha`).
        /// `status` is a `HyphaStatus` code, read for `RunEnded` only: 0 is a clean stop,
        /// `ClockRewound` a restart, any other status a failed run. `what` is the text of the
        /// error that escaped, any bytes; it is logged for `ConfigError` and `Exception` only.
        /// `exit` is one of `HYPHA_EXIT_*`; `restart` is true when simulated time went back and
        /// the caller builds the node again instead of exiting, and `exit` then holds
        /// `HYPHA_EXIT_RUNTIME`. `InvalidArgument` for an unknown phase, failure or status.
        fn lifecycle_end(
            phase: LifecyclePhase,
            failure: LifecycleFailure,
            status: i32,
            what: &[u8],
        ) -> LifecycleEnd;

        /// Attach a timer on framework time to the `WaitSet`: each due period comes out of
        /// `waitset_next` as a `Timer` item with the periods missed since the previous one (0 on
        /// time). Simulated time earlier than the timer has seen fires nothing and ends the run
        /// with `ClockRewound`. During a run, from the thread that pulls it, the timer joins at
        /// the next `waitset_next`, and its first period comes one period after the attach.
        /// `InvalidArgument`: a `period_nanos` of zero or above the largest framework duration.
        /// `InvalidState`: another thread inside a call or a run on the `WaitSet`.
        /// `ResourceLimit`: the registration limit.
        fn waitset_attach_timer(set: &WaitSet, period_nanos: u64) -> Attached;
        /// Remove a registration and release what it owns. During a run, from the thread that
        /// pulls it, the registration is never handed out again; an item already handed out
        /// stays valid until its `waitset_done`. From another thread during a run:
        /// `InvalidState`. An unknown registration: `InvalidArgument`.
        fn waitset_detach(set: &WaitSet, attachment: u64) -> Status;
        /// Hand out the next work item of a run, or its end. The first call opens a run and
        /// claims the `WaitSet` for the calling thread until the run ends; `limit_nanos` is read
        /// only then, and a nonzero value ends the run after that much host time
        /// (`RunReason::Deadline`, status `Ok`). Zero means no limit. An item is given to
        /// `waitset_done` on this thread before the next call. The next call after an `End` opens
        /// a new run; a call with an item still open ends the run with `InvalidState` in its
        /// report. `InvalidState`: a run inside a run, another thread inside a call or a run on
        /// the `WaitSet`, or a call from inside a cycle step of this run (the run goes on).
        fn waitset_next(set: &WaitSet, limit_nanos: u64) -> Work;
        /// Give back the work item `token` named, which the caller worked on, and release its
        /// sample. `result` is a `HyphaStatus` code: 0 goes on with the run, and any other
        /// status ends it as failed with that status, reported against the item's registration.
        /// For a step, 0 also sends the messages it staged, and any other status returns their
        /// loans unsent. To stop the run without failing it, call `waitset_request_stop`.
        /// Returns a `HyphaStatus` code: `InvalidArgument` for a `token` that is not the open
        /// item's (the item stays open) or a `result` that is no status; `InvalidState` when no
        /// item is open on this thread for this `WaitSet` or another thread is inside a call or a
        /// run on it.
        fn waitset_done(set: &WaitSet, token: u64, result: i32) -> i32;
        /// Ask a `WaitSet` to stop. Idempotent. With no run in progress it returns
        /// `InvalidState` and still records the stop, so the next run returns at once. Any
        /// thread may call it on a running `WaitSet`.
        fn waitset_request_stop(set: &WaitSet) -> Status;
        /// Ask the run of a `WaitSet` to end as failed with `ApplicationFailed`. Requests the
        /// stop as `waitset_request_stop` does, with its results. The run that ends while it is
        /// recorded reports `RunReason::RuntimeFailed` with this status and clears it; recorded
        /// before a run, that run fails at once. A cycle step that returns while it is recorded
        /// sends none of its staged messages. Any thread may call it on a running `WaitSet`.
        fn waitset_request_failure(set: &WaitSet) -> Status;
    }
}

pub(crate) use ffi::{
    ConfigCreated, ConfigKind, ConfigLen, ConfigValue, DefaultWaitSet, LifecycleEnd,
    LifecycleFailure, LifecyclePhase, LogModule, NodeCheck, NodeCreated, NodeStateBytes,
    NumberKind, PortDirection, Text, TopicRule,
};
// The hidden hooks of `waitset` (`waitset_next`, `waitset_done` and the calls beside them) name
// these.
pub use ffi::{Attached, CycleTime, RunReason, RunReport, Status, Work, WorkKind};

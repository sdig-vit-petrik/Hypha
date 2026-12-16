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
use crate::log::{log_enabled, log_module_register, log_write};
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
        code: i32,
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

    // No declaration names `Box<Config>`, so this makes `cxx` emit `rust::Box<Config>` and its
    // drop glue, which the C++ SDK adopts a created configuration into.
    impl Box<Config> {}

    extern "Rust" {
        /// A parameter configuration, loaded from a file or empty. It is the type of the
        /// configuration of a node as well; see `hypha_node_config`.
        type Config;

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
    }
}

pub(crate) use ffi::{
    ConfigCreated, ConfigKind, ConfigLen, ConfigValue, LogModule, NumberKind, Status, Text,
};

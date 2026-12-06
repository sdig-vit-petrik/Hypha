//! Safe Rust node runtime for hypha (`hypha_node::safe`).
//!
//! Only this crate depends on the transport backend (`hypha_shm` on Linux,
//! `hypha_iceoryx2` elsewhere; module `backend`) and on `hypha_sys`. `hypha_ffi` wraps
//! `hypha_node::safe` as the C ABI; the Rust SDK of the tools, the crate `hypha_sdk`,
//! calls the same functions.
//!
//! # Module map
//! - `safe`: safe Rust entrypoints wrapped by `hypha_ffi`
//! - `node` / `domain` / `process_stop` / `clean`: session lifecycle, `HYPHA_DOMAIN`, `SIGINT`/`SIGTERM`, SHM cleanup
//! - `publisher` / `subscriber` / `loan` / `sample` / `qos`: endpoints, loans
//! - `waitset`: single-threaded event loop, timers, subscriptions
//! - `cycle`: cycle registration, sources, tick execution, clock driver
//! - `config` / `param_topic` / `parameter_parse`: TOML parameter & port wiring
//! - `clock`: the framework clock across the C boundary
//! - `timeline`: where a node's time comes from, and its part in a replay
//! - `schema` / `node_state` / `node_discovery` / `metrics` / `log`: schemas, reporting, logging

mod backend;
pub mod clean;
pub mod clock;
pub mod config;
pub mod cycle;
pub mod domain;
pub mod fieldbus;
pub mod last_error;
pub mod loan;
pub mod log;
pub mod metrics;
pub mod node;
pub mod node_checks;
pub mod node_discovery;
pub mod node_state;
pub mod param_topic;
pub mod parameter_parse;
pub mod process_stop;
pub mod publisher;
pub mod qos;
pub mod safe;
pub mod sample;
pub mod schema;
pub mod status;
pub mod subscriber;
pub mod timeline;
pub mod waitset;
pub use waitset::{
    HYPHA_ATTACH_SUBSCRIPTION, HYPHA_ATTACH_TIMER, HyphaAttachment, HyphaAttachmentId,
    HyphaCallbackResult, HyphaContextRelease, HyphaDelivery, HyphaIntervalCallback,
    HyphaSubscriptionCallback, HyphaWaitSet, HyphaWaitSetRunReport,
};

pub use config::HyphaConfig;
pub use cycle::{
    HYPHA_CYCLE_VERDICT_NEVER_ARRIVED, HYPHA_CYCLE_VERDICT_STALE, HYPHA_CYCLE_VERDICT_USABLE,
    HYPHA_DEFAULT_ARRIVALS_PER_STEP, HYPHA_FAULT_STAGNANT, HYPHA_FAULT_STALE,
    HyphaClockDriverOptions, HyphaCycleBindingHealth, HyphaCycleBindingOptions,
    HyphaCycleBindingReport, HyphaCycleBindingView, HyphaCycleEmission, HyphaCycleHealth,
    HyphaCycleHeldReport, HyphaCycleImage, HyphaCycleInputMode, HyphaCycleSampleView,
    HyphaCycleStep, HyphaCycleTime, HyphaInputSource, HyphaInputSupervisionRequest,
    HyphaInputSupervisionResult, HyphaSupervisionLimits, HyphaSupervisionReport,
};

pub use fieldbus::{
    HyphaFieldbusDirection, HyphaFieldbusEndianness, HyphaFieldbusEndpointParamInfo,
    HyphaFieldbusFieldInfo, HyphaFieldbusHealth, HyphaFieldbusManifest, HyphaFieldbusManifestInfo,
    HyphaFieldbusParamKind, HyphaFieldbusPlan, HyphaFieldbusPlanInfo, HyphaFieldbusRouteInfo,
    HyphaFieldbusScalar,
};
pub use loan::HyphaLoan;
pub use log::{HyphaLogLevel, HyphaLogModule};
pub use node::HyphaNode;
pub use node_discovery::{HyphaNodeCallback, HyphaNodeInfo, HyphaTopicCallback, HyphaTopicInfo};

pub use param_topic::{
    HYPHA_PORT_INPUT, HYPHA_PORT_OUTPUT, HYPHA_PORT_TOPIC_OPTIONAL, HYPHA_PORT_TOPIC_REQUIRED,
};
pub use parameter_parse::{
    HYPHA_CONFIG_VALUE_BOOL, HYPHA_CONFIG_VALUE_FLOAT, HYPHA_CONFIG_VALUE_INT,
    HYPHA_CONFIG_VALUE_TEXT, HyphaConfigValue, HyphaNumberConstraint, HyphaParamResult,
};
pub use publisher::{HyphaPublisher, HyphaPublisherOptions};
pub use qos::HyphaQos;
pub use sample::HyphaReceivedSample;
pub use status::HyphaStatus;
pub use subscriber::{
    HYPHA_DEFAULT_NO_PUBLISHER_WARNING_NANOS, HyphaSampleIdentity, HyphaSubscriber,
    HyphaSubscriberCounters, HyphaSubscriberOptions,
};

/// The guard of `mutex`, taken as it is when a holder panicked.
#[inline]
pub(crate) fn locked<T>(mutex: &std::sync::Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

//! The node introspection: the rows of every endpoint and cycle the node holds. A row handle removes its row when it is dropped.

use hypha_core::introspection::{Identity, InputMode, OutputFailure};

use crate::cycle::{HyphaCycleBindingOptions, HyphaCycleInputMode, HyphaCycleOutputFailure};

pub(crate) use hypha_core::introspection::{IntrospectionRegistry, IntrospectionRow, Row};

/// The capture mode of an input binding, from its ABI options.
pub(crate) fn input_mode(options: &HyphaCycleBindingOptions) -> InputMode {
    match HyphaCycleInputMode::try_from(options.mode) {
        Ok(HyphaCycleInputMode::Queued) => {
            InputMode::Queued { max_samples_per_iteration: options.max_samples_per_iteration }
        }
        // A newest-only input examines one sample per step.
        Ok(HyphaCycleInputMode::Newest) => InputMode::Queued { max_samples_per_iteration: 1 },
        Ok(HyphaCycleInputMode::Latest) | Err(()) => InputMode::Latest,
    }
}

/// The failure handling of a cycle output, from its ABI tag.
pub(crate) fn output_failure(policy_tag: HyphaCycleOutputFailure) -> OutputFailure {
    match policy_tag {
        HyphaCycleOutputFailure::FailRun => OutputFailure::FailRun,
        HyphaCycleOutputFailure::DropPoolExhausted => OutputFailure::DropPoolExhausted,
    }
}

/// The identity of a node: its name, domain, process and creation time (ISO 8601 UTC).
pub(crate) fn identity(name: &str, created_wall_nanos: i64) -> Identity {
    Identity {
        node: name.to_owned(),
        domain: hypha_iceoryx2::domain::domain().map_or_else(|_| String::new(), str::to_owned),
        pid: i32::try_from(std::process::id()).unwrap_or(i32::MAX),
        created: hypha_time::Time::from_nanos(created_wall_nanos).utc().to_string(),
        hypha: env!("CARGO_PKG_VERSION").to_owned(),
    }
}

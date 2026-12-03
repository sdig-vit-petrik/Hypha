//! The node introspection: endpoint/cycle rows and the serialized snapshot of one node.
//! A row handle removes its row when it is dropped.

use hypha_msgs::hypha_msgs::{
    IntrospectedCycle, IntrospectedEndpoint, IntrospectedInput, NodeIntrospection,
};
use hypha_support::introspection::{
    CycleRow, EndpointRow, Identity, InputBindingRow, InputMode, InputRole, Snapshot,
};

use crate::cycle::{HyphaCycleBindingOptions, HyphaCycleInputMode};
use crate::node::HyphaNode;

pub(crate) use hypha_support::introspection::{IntrospectionRegistry, IntrospectionRow, Row};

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

/// The introspection snapshot of `node` as the message `~/introspection` carries.
#[must_use]
pub fn node_introspect(node: &HyphaNode) -> NodeIntrospection {
    to_message(&node.introspection.snapshot())
}

fn to_message(snapshot: &Snapshot) -> NodeIntrospection {
    NodeIntrospection {
        node: snapshot.identity.node.clone(),
        domain: snapshot.identity.domain.clone(),
        pid: snapshot.identity.pid,
        created: snapshot.identity.created.clone(),
        hypha: snapshot.identity.hypha.clone(),
        subscribers: snapshot.subscribers.iter().map(endpoint_message).collect(),
        publishers: snapshot.publishers.iter().map(endpoint_message).collect(),
        cycles: snapshot.cycles.iter().map(cycle_message).collect(),
        input_bindings: snapshot.input_bindings.iter().map(input_message).collect(),
    }
}

fn endpoint_message(row: &EndpointRow) -> IntrospectedEndpoint {
    IntrospectedEndpoint {
        id: row.id,
        topic: row.topic.clone(),
        data_type: row.data_type.clone(),
        md5: row.md5.clone(),
        queue_depth: u32::try_from(row.queue_depth).unwrap_or(u32::MAX),
        latched: row.latched,
        output_cycle: row.output.as_ref().map(|output| output.cycle.clone()).unwrap_or_default(),
    }
}

fn cycle_message(row: &CycleRow) -> IntrospectedCycle {
    IntrospectedCycle {
        name: row.name.clone(),
        has_period: row.period_nanos.is_some(),
        period_nanos: row.period_nanos.unwrap_or(0),
        inputs: u32::try_from(row.inputs).unwrap_or(u32::MAX),
        outputs: u32::try_from(row.outputs).unwrap_or(u32::MAX),
        triggers: row.triggers.clone(),
    }
}

fn input_message(row: &InputBindingRow) -> IntrospectedInput {
    let (mode, max_samples_per_iteration) = match row.mode {
        InputMode::Latest => (IntrospectedInput::MODE_LATEST, 0),
        InputMode::Queued { max_samples_per_iteration } => {
            let samples = u32::try_from(max_samples_per_iteration).unwrap_or(u32::MAX);
            (IntrospectedInput::MODE_QUEUED, samples)
        }
    };
    let supervision = row.supervision.unwrap_or(hypha_support::introspection::Supervision {
        silence_nanos: 0,
        stagnation_nanos: 0,
        ignored: false,
    });
    IntrospectedInput {
        cycle: row.cycle.clone(),
        index: row.index,
        topic: row.topic.clone(),
        subscriber_id: row.subscriber.unwrap_or(0),
        required: matches!(row.role, InputRole::Required),
        mode,
        max_samples_per_iteration,
        supervised: row.supervision.is_some(),
        silence_nanos: supervision.silence_nanos,
        stagnation_nanos: supervision.stagnation_nanos,
        ignored: supervision.ignored,
    }
}

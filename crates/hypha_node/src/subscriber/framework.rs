//! The framework-owned inputs of a node, such as `/clock` and `/clock_progress`. Each is
//! an ordinary subscriber whose every frame is validated against a fixed identity.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicU8, AtomicU64, AtomicUsize};
use std::time::Duration;

use hypha_core::frame_validation::FrameValidator;
use hypha_core::port::TopicSpec;

use super::loan_budget::LoanBudget;
use super::{HyphaSubscriber, NoPublisherWatch};
use crate::status::Error;

/// Open a framework input on `topic`, which keeps `depth` samples and validates every
/// frame against the identity of the topic's type.
pub(crate) fn create_framework_subscriber(
    transport: &crate::backend::Transport,
    introspection: &Arc<hypha_core::introspection::IntrospectionRegistry>,
    clock: &'static dyn crate::timeline::HostClock,
    topic: crate::timeline::FrameworkTopic<'_>,
    depth: usize,
) -> Result<Box<HyphaSubscriber>, Error> {
    let crate::timeline::FrameworkTopic { topic, data_type, md5 } = topic;
    let schema_hash = hypha_wire::schema_hash_from_md5(md5).ok_or(Error::InvalidSchema)?;
    // A framework input declares no policy: it adopts the topic's service.
    let spec = TopicSpec::new(topic).keeping(depth).with_type(data_type).with_md5(md5);
    let port = transport.subscribe(&spec).map_err(Error::from)?;
    let budget = Arc::new(LoanBudget {
        budget: AtomicUsize::new(1),
        held: AtomicUsize::new(0),
        refused: AtomicU64::new(0),
    });
    Ok(Box::new(HyphaSubscriber {
        owner_node: None,
        clock,
        topic: topic.to_owned(),
        data_type: data_type.to_owned(),
        md5: String::new(),
        port,
        budget,
        // The node drains it itself; nothing else may claim it.
        mode: AtomicU8::new(super::MODE_FRAMEWORK),
        attached: AtomicBool::new(false),
        validator: FrameValidator::new(Some(schema_hash)),
        no_publisher_watch: NoPublisherWatch::new(Duration::ZERO, clock.instant()),
        rejection_report: hypha_time::Throttle::new(super::REJECTION_REPORT_NANOS),
        transport_failing: AtomicBool::new(false),
        introspection: hypha_core::introspection::IntrospectionRow::new(
            introspection,
            hypha_core::introspection::Row::Subscriber(hypha_core::introspection::EndpointRow {
                md5: md5.to_owned(),
                ..hypha_core::introspection::EndpointRow::new(topic, data_type)
            }),
        ),
    }))
}

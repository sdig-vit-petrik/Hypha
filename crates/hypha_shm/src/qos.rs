//! The policy of a topic. The rules are `hypha_core::port::qos`; this module sizes them in
//! this transport's layout.

use hypha_core::port::{PayloadCapacity, PortError, QosPolicy, QosRequest, TopicSpec};

pub use hypha_core::port::qos::{
    DEFAULT_MAX_DEPTH, DEFAULT_MAX_PUBLISHERS, DEFAULT_MAX_SUBSCRIBERS, FRAMEWORK_MAX_DEPTH,
    FRAMEWORK_MAX_PUBLISHERS, FRAMEWORK_MAX_SUBSCRIBERS, FRAMEWORK_TOPICS, PoolSize,
    RESERVED_OBSERVER_SUBSCRIBERS, default_policy, framework_policy, is_framework_topic,
    pool_samples, pool_samples_for, subscriber_capacity, undeclared_creation_policy,
};

/// The pool of one publisher of `policy` whose messages are at most `payload` bytes,
/// holding `loaned_samples` loans: [`pool_samples`] slots of the frame header and `payload`.
#[must_use]
pub fn pool_size(
    topic: &str,
    policy: &QosPolicy,
    loaned_samples: usize,
    payload: usize,
) -> PoolSize {
    hypha_core::port::qos::pool_size(
        topic,
        policy,
        loaned_samples,
        crate::layout::slot_size(payload),
    )
}

/// Checks the policy an endpoint declares.
///
/// # Errors
/// [`PortError::InvalidArgument`] when the declared policy is outside the hard bounds.
pub(crate) fn check_request(topic: &str, request: &QosRequest) -> Result<(), PortError> {
    let QosRequest::Declared(policy) = request else {
        return Ok(());
    };
    policy.validate().map_err(|cause| {
        log::error!(target: "hypha/transport", "hypha_shm: topic '{topic}': {cause}");
        PortError::InvalidArgument
    })
}

/// The payload capacity of a publisher of `spec`: the encoded size of a fixed-size type,
/// else what the spec asks.
///
/// # Errors
/// [`PortError::InvalidTopic`] for a definition that does not describe its type or does not
/// hash to its MD5, [`PortError::InvalidArgument`] for a limit of zero on a variable type.
pub(crate) fn resolve_payload(spec: &TopicSpec) -> Result<PayloadCapacity, PortError> {
    use hypha_msgdef::size::{EncodedSize, SizeError, verified_encoded_size};

    let refuse = |what: String| {
        log::error!(target: "hypha/transport", "hypha_shm: topic '{}': the definition of {} {what}",
            spec.name, spec.data_type);
        PortError::InvalidTopic
    };
    let fixed = match verified_encoded_size(&spec.data_type, &spec.md5, &spec.definition) {
        Ok(EncodedSize::Fixed(size)) => Some(size),
        Ok(EncodedSize::Variable) => None,
        // Only an empty message has empty text, and its MD5 says so.
        Err(_) if spec.definition.is_empty() => None,
        Err(SizeError::Unreadable) => return Err(refuse("does not fully describe it".to_owned())),
        Err(SizeError::Md5Mismatch { computed }) => {
            return Err(refuse(format!("hashes to {computed}, not to its MD5 {}", spec.md5)));
        }
        Err(SizeError::NestingTooDeep { limit }) => {
            return Err(refuse(format!("nests deeper than {limit} levels")));
        }
        Err(SizeError::TooLarge) => {
            return Err(refuse(format!(
                "expands to more than {} nested messages or {} bytes",
                hypha_msgdef::spec::MAX_EXPANDED_MESSAGES,
                usize::MAX
            )));
        }
    };
    hypha_core::port::qos::resolve_payload(spec.payload_capacity, fixed)
}

/// The slots of a publisher's first port: what the subscribers of `control` need now
/// ([`pool_samples_for`] of their depths), or with none yet what one subscriber of the
/// stream's deepest queue needs, so the usual first subscriber grows nothing. Never more
/// than the policy's worst case.
pub(crate) fn first_port_slots(control: &crate::control::Control, max_loans: usize) -> usize {
    let depths: Vec<usize> =
        control.subscribers().map(|entry| entry.depth.clamp(1, control.max_depth())).collect();
    let depths = if depths.is_empty() { vec![control.max_depth()] } else { depths };
    hypha_core::port::qos::pool_samples_for(depths, max_loans).min(
        hypha_core::port::qos::pool_samples(
            control.policy(),
            control.subscriber_slots(),
            max_loans,
        ),
    )
}

#[cfg(test)]
mod tests {
    use std::fmt::Write as _;

    use hypha_core::port::{PortError, TopicSpec};

    use super::resolve_payload;
    use crate::test_log::{install, logged};

    /// A chain of `levels` types, `p/T0` first, the last holding an `int32`.
    fn chain(levels: usize) -> String {
        let mut text = String::new();
        for level in 0..levels {
            if level != 0 {
                let _ = writeln!(text, "{}\nMSG: p/T{level}", "=".repeat(80));
            }
            if level.saturating_add(1) < levels {
                let _ = writeln!(text, "p/T{} child", level.saturating_add(1));
            } else {
                text.push_str("int32 value\n");
            }
        }
        text
    }

    /// A definition that does not describe its type, hash to its MD5, or fit the limits of
    /// a size is refused as an invalid topic, with a line that says which.
    #[test]
    fn a_definition_that_cannot_size_its_type_is_refused_with_the_reason() {
        install();
        let huge = "uint8[18446744073709551615] a\nuint8[18446744073709551615] b";
        let huge_md5 = hypha_msgdef::md5::md5_from_definition("p/Huge", huge).expect("md5");
        let fixed_md5 =
            hypha_msgdef::md5::md5_from_definition("p/Fixed", "int32 value").expect("md5");
        let zero = "0123456789abcdef0123456789abcdef";
        let rows = [
            (
                "unreadable",
                "p/A",
                zero,
                "q/Missing m".to_owned(),
                "p/A does not fully describe it".to_owned(),
            ),
            (
                "mismatch",
                "p/Fixed",
                zero,
                "int32 value".to_owned(),
                format!("p/Fixed hashes to {fixed_md5}, not to its MD5 {zero}"),
            ),
            ("nested", "p/T0", zero, chain(65), "p/T0 nests deeper than 64 levels".to_owned()),
            (
                "huge",
                "p/Huge",
                huge_md5.as_str(),
                huge.to_owned(),
                "p/Huge expands to more than 65536 nested messages".to_owned(),
            ),
        ];
        for (label, data_type, md5, definition, said) in rows {
            let name = format!("/qos_refused_{label}");
            let spec = TopicSpec::new(&name)
                .with_type(data_type)
                .with_md5(md5)
                .with_definition(&definition);
            assert_eq!(resolve_payload(&spec), Err(PortError::InvalidTopic), "{label}");
            let line = format!("topic '{name}': the definition of {said}");
            assert!(logged(log::Level::Error, &line), "{label}: no line holds '{line}'");
        }
    }
}

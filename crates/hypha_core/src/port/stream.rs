//! The streams of a topic: one stream for each schema a topic name carries.
//!
//! A topic name carries one stream per schema hash (topic name overloading, #209). The
//! stream of `/odom` with the schema hash `h` is named `odom@<h in 16 hex digits>`. The
//! suffix has a fixed length and is read from the right, so every topic name, one with an
//! `@` too, has one stream name, and a stream name gives its topic and hash back.

use hypha_wire::frame::{FLAG_LATCHED, FrameHeader, TopicCode, verify};

use crate::port::{MAX_RECORDED_TOPIC_NAME_BYTES, MAX_TOPIC_NAME_BYTES, PortError, TopicSpec};

/// The digits of the schema hash in a stream's name.
const HASH_DIGITS: usize = 16;

/// One stream: a topic name and the schema hash of the frames it carries.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Stream {
    /// The public topic name, with its leading `/`.
    pub topic: String,
    /// The schema hash of every frame of the stream; 0 for the stream of no schema.
    pub schema_hash: u64,
}

impl Stream {
    /// The stream an endpoint of `spec` publishes on or reads alone.
    ///
    /// # Errors
    /// [`PortError::InvalidTopic`] for an MD5 that is not one.
    pub fn of(spec: &TopicSpec) -> Result<Self, PortError> {
        let schema_hash = spec.stream_schema_hash().ok_or(PortError::InvalidTopic)?;
        Ok(Self { topic: spec.name.clone(), schema_hash })
    }

    /// The stream a stream name names; `None` for a name that is no stream of this build.
    #[must_use]
    pub fn of_service(service_name: &str) -> Option<Self> {
        let (bare, digits) = service_name.rsplit_once('@')?;
        let is_hash = digits.len() == HASH_DIGITS
            && digits.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b));
        if bare.is_empty() || !is_hash {
            return None;
        }
        let schema_hash = u64::from_str_radix(digits, 16).ok()?;
        Some(Self { topic: format!("/{bare}"), schema_hash })
    }

    /// The stream's name.
    #[must_use]
    pub fn service_name(&self) -> String {
        stream_service_name(&self.topic, self.schema_hash)
    }
}

/// The name of the stream of `topic` with `schema_hash`: the topic without one leading
/// `/`, then `@` and the hash in 16 hex digits, so `/odom` and `odom` are one topic.
#[must_use]
pub fn stream_service_name(topic: &str, schema_hash: u64) -> String {
    let bare = topic.strip_prefix('/').unwrap_or(topic);
    format!("{bare}@{schema_hash:016x}")
}

/// Why the topic name of `spec` is too long for its stream, or `None` when it fits: for
/// its stream name, or for the schema directory of an endpoint that writes a record.
#[must_use]
pub fn overlong_reason(spec: &TopicSpec) -> Option<String> {
    let bare = spec.name.strip_prefix('/').unwrap_or(&spec.name);
    let (limit, what) = if spec.has_valid_schema_identity() {
        (MAX_RECORDED_TOPIC_NAME_BYTES, "the schema directory of an endpoint with an MD5 leaves")
    } else {
        (MAX_TOPIC_NAME_BYTES, "a stream's service name leaves")
    };
    (bare.len() > limit).then(|| {
        format!(
            "topic '{}' is refused: {} bytes after its '/', more than the {limit} {what}",
            spec.name,
            bare.len()
        )
    })
}

/// True when a sample is history of an unlatched publisher (sent before the subscriber
/// existed, at `created_nanos`, without [`FLAG_LATCHED`]) and its frame verifies. A
/// corrupt header that claims history fails verification and is delivered, so the
/// validator counts it.
#[must_use]
pub fn is_unlatched_history(
    topic: &str,
    frame: &FrameHeader,
    payload: &[u8],
    created_nanos: u64,
) -> bool {
    let sent_before_subscriber = frame.metadata.transport_sent_nanos < created_nanos;
    let unlatched = frame.flags & FLAG_LATCHED == 0;
    // The code is computed only for a sample that claims history.
    sent_before_subscriber && unlatched && verify(TopicCode::of(topic), frame, payload).is_ok()
}

#[cfg(test)]
mod tests {
    use hypha_wire::frame::{FLAG_LATCHED, FrameHeader, FrameMetadata, TopicCode, seal};

    use super::{Stream, is_unlatched_history, stream_service_name};

    #[test]
    fn a_service_name_gives_back_its_topic_and_hash() {
        let name = stream_service_name("/camera/image", 0x0123_4567_89ab_cdef);
        assert_eq!(name, "camera/image@0123456789abcdef");
        assert_eq!(stream_service_name("camera/image", 0x0123_4567_89ab_cdef), name);
        let stream = Stream::of_service(&name);
        assert_eq!(
            stream,
            Some(Stream { topic: "/camera/image".to_owned(), schema_hash: 0x0123_4567_89ab_cdef })
        );
        let at = Stream::of_service(&stream_service_name("/mail@0123456789abcdef", 7));
        assert_eq!(
            at.map(|stream| (stream.topic, stream.schema_hash)),
            Some(("/mail@0123456789abcdef".to_owned(), 7))
        );
    }

    #[test]
    fn a_service_without_a_hash_suffix_is_no_stream() {
        for name in [
            "odom",
            "odom@",
            "odom@123",
            "@0123456789abcdef",
            "odom@+123456789abcdef",
            "odom@0123456789ABCDEF",
        ] {
            assert_eq!(Stream::of_service(name), None, "{name}");
        }
    }

    const TOPIC: &str = "/latch";
    const CREATED: u64 = 1_000;
    const PAYLOAD: &[u8] = b"sample";

    fn sealed(sent: u64, flags: u32) -> FrameHeader {
        let metadata = FrameMetadata {
            schema_hash: 1,
            publisher_id: 2,
            sequence: 3,
            transport_sent_nanos: sent,
            framework_sent_nanos: sent,
        };
        seal(TopicCode::of(TOPIC), metadata, flags, PAYLOAD)
    }

    #[test]
    fn only_an_old_verified_unlatched_frame_is_history() {
        assert!(is_unlatched_history(TOPIC, &sealed(CREATED - 1, 0), PAYLOAD, CREATED));
        assert!(!is_unlatched_history(TOPIC, &sealed(CREATED - 1, FLAG_LATCHED), PAYLOAD, CREATED));
        assert!(!is_unlatched_history(TOPIC, &sealed(CREATED + 1, 0), PAYLOAD, CREATED));
        let mut corrupt = sealed(CREATED + 5, 0);
        corrupt.metadata.transport_sent_nanos = CREATED - 1;
        assert!(
            !is_unlatched_history(TOPIC, &corrupt, PAYLOAD, CREATED),
            "a corrupt header is delivered"
        );
    }
}

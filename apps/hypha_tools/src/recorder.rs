//! Pure core of `hypha record`: writes MCAP containers with schemas, channels, and message records.

use crate::stream::{stream_title, type_label};
use hypha_sdk::QosPolicy;
use hypha_sdk::msgdef::definition::parse_definition;
use hypha_sdk::msgdef::resolve::{definition_text, definition_text_with_padding, message_identity};
use hypha_sdk::msgdef::spec::TypeName;
use mcap::records::MessageHeader;
use mcap::{Compression, WriteOptions, Writer};
use std::collections::BTreeMap;
use std::fs::File;
use std::io::BufWriter;
use std::path::Path;

/// Profile name for ROS 1 MCAP recordings.
pub const MCAP_PROFILE: &str = "ros1";
/// Standard ROS 1 message encoding identifier.
pub const ROS1_MESSAGE_ENCODING: &str = "ros1";
/// Standard ROS 1 schema encoding identifier.
pub const ROS1_SCHEMA_ENCODING: &str = "ros1msg";
/// Key for MD5 hash in channel metadata. `hypha_testing_mcap::MD5_METADATA_KEY`, the
/// golden-sample reader's copy, must stay equal to it.
pub const MD5_METADATA_KEY: &str = "md5sum";
/// Channel metadata key for Hypha's runtime-only definition extensions.
///
/// The MCAP `ros1msg` schema stays canonical; this metadata lets playback restore the
/// private wire-layout and checksum information without adding it to ROS fields or identity.
pub const RUNTIME_DEFINITION_METADATA_KEY: &str = "hypha.ros1.runtime_definition";
/// Channel metadata keys of the stream's service policy: its name, the publishers and the
/// subscribers it admits, and the deepest queue a subscriber may ask for. A recording
/// without them plays with no policy declared.
pub const QOS_NAME_KEY: &str = "hypha.qos.name";
/// See [`QOS_NAME_KEY`].
pub const QOS_MAX_PUBLISHERS_KEY: &str = "hypha.qos.maxPublishers";
/// See [`QOS_NAME_KEY`].
pub const QOS_MAX_SUBSCRIBERS_KEY: &str = "hypha.qos.maxSubscribers";
/// See [`QOS_NAME_KEY`].
pub const QOS_MAX_DEPTH_KEY: &str = "hypha.qos.maxDepth";

/// Chunk compression of an MCAP recording.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum McapCompression {
    /// LZ4 chunk compression (default).
    #[default]
    Lz4,
    /// Zstandard chunk compression.
    Zstd,
    /// Uncompressed chunks.
    None,
}

/// A decoded bus sample ready to be recorded into MCAP.
#[derive(Debug, Clone)]
pub struct RecordSample<'a> {
    /// Bus topic name.
    pub topic: &'a str,
    /// Message data type name (e.g. `"std_msgs/Float64"`).
    pub data_type: &'a str,
    /// 32-hex MD5 digest.
    pub md5: &'a str,
    /// Full definition text (empty if unresolved).
    pub definition: &'a str,
    /// Serialized payload bytes.
    pub bytes: &'a [u8],
    /// Actual capture UTC, in nanoseconds since 1970-01-01.
    pub log_time_nanos: u64,
    /// Transport send time mapped into UTC, in the same epoch.
    pub publish_time_nanos: u64,
    /// The service policy of the sample's stream, when it is known. It is written to the
    /// channel the first time the stream is seen.
    pub policy: Option<&'a QosPolicy>,
}

/// One MCAP channel: the stream of one schema on one topic.
#[derive(Debug)]
struct ChannelState {
    channel_id: u16,
    sequence: u32,
    messages: u64,
    /// The channel's type as a line names it, `type (md5 start)`.
    label: String,
    /// The normalized runtime definition used to restore private annotations on playback.
    runtime_definition: Option<String>,
}

/// What a recording holds of one channel.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChannelCount {
    /// The topic name.
    pub topic: String,
    /// The channel's type as a line names it: `type (md5 start)`.
    pub label: String,
    /// Messages written to the channel.
    pub messages: u64,
}

impl ChannelCount {
    /// The channel as a line names it: its topic, and its type and MD5 start when `all`
    /// holds another channel of the topic.
    #[must_use]
    pub fn title(&self, all: &[Self]) -> String {
        let shared = all.iter().filter(|other| other.topic == self.topic).take(2).count() > 1;
        stream_title(&self.topic, &self.label, shared)
    }
}

/// The stream a sample is written to: its topic and MD5, not case sensitive.
type ChannelKey = (String, String);

/// MCAP recorder managing channels, schemas, and thread-safe chunked recording.
pub struct Recorder {
    writer: Option<Writer<BufWriter<File>>>,
    opened: bool,
    error: String,
    record_error: Option<String>,
    state: RecorderState,
}

#[derive(Debug, Default)]
struct RecorderState {
    channels: BTreeMap<ChannelKey, ChannelState>,
    channel_order: Vec<ChannelKey>,
}

impl Recorder {
    /// Creates a new `Recorder` opening the destination file with default (LZ4) compression.
    pub fn new<P: AsRef<Path>>(path: P) -> Self {
        Self::with_compression(path, McapCompression::Lz4)
    }

    /// A recorder that failed to open, with the reason.
    fn failed(error: String) -> Self {
        Self {
            writer: None,
            opened: false,
            error,
            record_error: None,
            state: RecorderState::default(),
        }
    }

    /// Creates a new `Recorder` with specified compression algorithm.
    pub fn with_compression<P: AsRef<Path>>(path: P, compression: McapCompression) -> Self {
        let file_res = File::create(path.as_ref());
        match file_res {
            Ok(file) => {
                let buf = BufWriter::new(file);
                let mut write_options = WriteOptions::new().profile(MCAP_PROFILE);
                write_options = match compression {
                    McapCompression::Zstd => write_options.compression(Some(Compression::Zstd)),
                    McapCompression::None => write_options.compression(None),
                    McapCompression::Lz4 => write_options.compression(Some(Compression::Lz4)),
                };

                match Writer::with_options(buf, write_options) {
                    Ok(writer) => Self {
                        writer: Some(writer),
                        opened: true,
                        error: String::new(),
                        record_error: None,
                        state: RecorderState::default(),
                    },
                    Err(e) => Self::failed(e.to_string()),
                }
            }
            Err(e) => Self::failed(e.to_string()),
        }
    }

    /// Whether the writer was successfully opened.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.opened
    }

    /// Returns error message if `is_open()` is false.
    #[must_use]
    pub fn open_error(&self) -> &str {
        &self.error
    }

    /// Records a single sample, declaring schema and channel if its stream, the topic and the
    /// MD5, is first seen. One topic with two schemas is two channels.
    #[allow(clippy::manual_let_else, reason = "retain the schema validation error for the caller")]
    pub fn record(&mut self, sample: &RecordSample<'_>) -> bool {
        self.record_error = None;
        if self.writer.is_none() {
            self.record_error = Some("the recorder is not open or has been finished".to_string());
            return false;
        }
        let (schema_definition, runtime_definition) =
            match normalize_runtime_definition(sample.data_type, sample.md5, sample.definition) {
                Ok(definition) => definition,
                Err(cause) => {
                    self.record_error = Some(format!(
                        "invalid {} definition for {}: {cause}",
                        ROS1_SCHEMA_ENCODING, sample.data_type
                    ));
                    return false;
                }
            };
        let Some(ref mut writer) = self.writer else {
            self.record_error = Some("the recorder is not open or has been finished".to_string());
            return false;
        };

        let state = &mut self.state;
        let key = (sample.topic.to_owned(), sample.md5.to_ascii_lowercase());
        let (channel_id, sequence) = if let Some(ts) = state.channels.get_mut(&key) {
            if ts.runtime_definition != runtime_definition {
                self.record_error = Some(format!(
                    "topic '{}' has conflicting runtime definition metadata for MD5 {}",
                    sample.topic, sample.md5
                ));
                return false;
            }
            let seq = ts.sequence;
            ts.sequence = ts.sequence.saturating_add(1);
            ts.messages = ts.messages.saturating_add(1);
            (ts.channel_id, seq)
        } else {
            let schema_id = match writer.add_schema(
                sample.data_type,
                ROS1_SCHEMA_ENCODING,
                schema_definition.as_bytes(),
            ) {
                Ok(schema_id) => schema_id,
                Err(error) => {
                    self.record_error = Some(error.to_string());
                    return false;
                }
            };

            let mut metadata = BTreeMap::new();
            metadata.insert(MD5_METADATA_KEY.to_string(), sample.md5.to_owned());
            if let Some(definition) = &runtime_definition {
                metadata.insert(RUNTIME_DEFINITION_METADATA_KEY.to_owned(), definition.clone());
            }
            if let Some(policy) = sample.policy {
                write_policy(&mut metadata, policy);
            }

            let channel_id =
                match writer.add_channel(schema_id, sample.topic, ROS1_MESSAGE_ENCODING, &metadata)
                {
                    Ok(channel_id) => channel_id,
                    Err(error) => {
                        self.record_error = Some(error.to_string());
                        return false;
                    }
                };

            state.channel_order.push(key.clone());
            let label = type_label(sample.data_type, sample.md5);
            state.channels.insert(
                key,
                ChannelState { channel_id, sequence: 1, messages: 1, label, runtime_definition },
            );

            (channel_id, 0)
        };

        let header = MessageHeader {
            channel_id,
            sequence,
            log_time: sample.log_time_nanos,
            publish_time: sample.publish_time_nanos,
        };

        match writer.write_to_known_channel(&header, sample.bytes) {
            Ok(()) => true,
            Err(error) => {
                self.record_error = Some(error.to_string());
                false
            }
        }
    }

    /// Why the last call to [`Recorder::record`] was refused, if it was.
    #[must_use]
    pub fn last_record_error(&self) -> Option<&str> {
        self.record_error.as_deref()
    }

    /// Finalizes the MCAP file, writing the summary section and footer. Only the first
    /// call writes them; a later one does nothing.
    ///
    /// # Errors
    /// The writer's error when the summary or the footer cannot be written.
    pub fn finish(&mut self) -> Result<(), String> {
        match self.writer.take() {
            Some(mut writer) => writer
                .finish()
                .map(|_| ())
                .map_err(|e| format!("failed to finalize mcap index: {e}")),
            None => Ok(()),
        }
    }

    /// Returns per-channel recorded message counts in order of discovery.
    #[must_use]
    pub fn counters(&self) -> Vec<ChannelCount> {
        let state = &self.state;
        state
            .channel_order
            .iter()
            .filter_map(|key| {
                let channel = state.channels.get(key)?;
                Some(ChannelCount {
                    topic: key.0.clone(),
                    label: channel.label.clone(),
                    messages: channel.messages,
                })
            })
            .collect()
    }
}

/// Keeps private annotations out of the MCAP ROS schema while retaining them for Hypha playback.
///
/// # Errors
/// A malformed extended definition, unresolved dependency, or MD5 mismatch.
pub(crate) fn normalize_runtime_definition(
    data_type: &str,
    md5: &str,
    definition: &str,
) -> Result<(String, Option<String>), String> {
    let has_runtime_annotation = definition.lines().any(|line| {
        let line = line.trim();
        ["##@Padding", "##@CRC"].iter().any(|annotation| {
            line.strip_prefix(annotation)
                .is_some_and(|rest| rest.is_empty() || rest.starts_with(char::is_whitespace))
        })
    });
    if !has_runtime_annotation {
        return Ok((definition.to_owned(), None));
    }

    let (package, name) = data_type
        .split_once('/')
        .filter(|(package, name)| {
            !package.is_empty() && !name.is_empty() && !package.contains('/') && !name.contains('/')
        })
        .ok_or_else(|| format!("`{data_type}` is not a `package/Name` type"))?;
    let root = TypeName::new(package, name);
    let specs = parse_definition(&root, definition).map_err(|error| error.to_string())?;
    if !specs.values().any(|spec| !spec.padding.is_empty() || spec.crc.is_some()) {
        return Ok((definition.to_owned(), None));
    }
    let canonical = definition_text(&specs, &root).map_err(|error| error.to_string())?;
    let actual_md5 = message_identity(&specs, &root).map_err(|error| error.to_string())?;
    if !actual_md5.eq_ignore_ascii_case(md5) {
        return Err(format!("the definition hashes to {actual_md5}, not to {md5}"));
    }
    let runtime = definition_text_with_padding(&specs, &root).map_err(|error| error.to_string())?;
    Ok((canonical, Some(runtime)))
}

/// Writes `policy` under the `QOS_*` keys of a channel's metadata.
fn write_policy(metadata: &mut BTreeMap<String, String>, policy: &QosPolicy) {
    metadata.insert(QOS_NAME_KEY.to_owned(), policy.name.clone());
    metadata.insert(QOS_MAX_PUBLISHERS_KEY.to_owned(), policy.max_publishers.to_string());
    metadata.insert(QOS_MAX_SUBSCRIBERS_KEY.to_owned(), policy.max_subscribers.to_string());
    metadata.insert(QOS_MAX_DEPTH_KEY.to_owned(), policy.max_depth.to_string());
}

/// The service policy a channel's metadata holds: `Ok(None)` when it holds none of the
/// `QOS_*` keys, and an error when the keys are partial, not numbers, or not a policy.
///
/// # Errors
/// A message that names the first key that is missing or malformed.
pub fn read_policy(metadata: &BTreeMap<String, String>) -> Result<Option<QosPolicy>, String> {
    let keys = [QOS_NAME_KEY, QOS_MAX_PUBLISHERS_KEY, QOS_MAX_SUBSCRIBERS_KEY, QOS_MAX_DEPTH_KEY];
    let present = keys.iter().filter(|key| metadata.contains_key(**key)).count();
    if present == 0 {
        return Ok(None);
    }
    let value = |key: &str| -> Result<&str, String> {
        metadata.get(key).map(String::as_str).ok_or_else(|| format!("'{key}' is missing"))
    };
    let count = |key: &str| -> Result<usize, String> {
        value(key)?.parse::<usize>().map_err(|_| format!("'{key}' is not a count"))
    };
    let policy = QosPolicy::new(
        value(QOS_NAME_KEY)?,
        count(QOS_MAX_PUBLISHERS_KEY)?,
        count(QOS_MAX_SUBSCRIBERS_KEY)?,
        count(QOS_MAX_DEPTH_KEY)?,
    );
    policy.validate()?;
    Ok(Some(policy))
}

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("hypha record: {error}");
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn metadata(pairs: &[(&str, &str)]) -> BTreeMap<String, String> {
        pairs.iter().map(|(key, value)| ((*key).to_owned(), (*value).to_owned())).collect()
    }

    /// The metadata of a complete policy: `twist`, 2 publishers, 4 subscribers, depth 100.
    const WHOLE: [(&str, &str); 4] = [
        (QOS_NAME_KEY, "twist"),
        (QOS_MAX_PUBLISHERS_KEY, "2"),
        (QOS_MAX_SUBSCRIBERS_KEY, "4"),
        (QOS_MAX_DEPTH_KEY, "100"),
    ];

    /// [`WHOLE`] with one key replaced.
    fn with(key: &str, value: &str) -> BTreeMap<String, String> {
        let mut map = metadata(&WHOLE);
        map.insert(key.to_owned(), value.to_owned());
        map
    }

    #[test]
    fn the_policy_keys_read_back_what_was_written() {
        let policy = QosPolicy::new("twist", 2, 4, 100);
        let mut written = BTreeMap::new();
        write_policy(&mut written, &policy);
        assert_eq!(read_policy(&written), Ok(Some(policy.clone())));
        assert_eq!(read_policy(&metadata(&WHOLE)), Ok(Some(policy)));
        assert_eq!(read_policy(&BTreeMap::new()), Ok(None), "no key: no policy");
    }

    #[test]
    fn a_partial_or_malformed_policy_is_refused() {
        let refused = [
            ("a key missing", metadata(&WHOLE[..3])),
            ("a count not a number", with(QOS_MAX_PUBLISHERS_KEY, "two")),
            ("a depth beyond the bound", with(QOS_MAX_DEPTH_KEY, "100000")),
            ("a name that is no policy name", with(QOS_NAME_KEY, "bad name")),
        ];
        for (case, input) in refused {
            assert!(read_policy(&input).is_err(), "{case}");
        }
    }
}

//! Pure core of `hypha record`: writes MCAP containers with schemas, channels, and message records.

use crate::stream::{stream_title, type_label};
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
    /// `None` once finished.
    writer: Option<Writer<BufWriter<File>>>,
    state: RecorderState,
}

#[derive(Debug, Default)]
struct RecorderState {
    channels: BTreeMap<ChannelKey, ChannelState>,
    channel_order: Vec<ChannelKey>,
}

impl Recorder {
    /// Creates the destination file with the default (LZ4) compression.
    ///
    /// # Errors
    /// Why the file or its MCAP header cannot be written.
    pub fn create<P: AsRef<Path>>(path: P) -> Result<Self, String> {
        Self::with_compression(path, McapCompression::Lz4)
    }

    /// Creates the destination file with `compression`.
    ///
    /// # Errors
    /// Why the file or its MCAP header cannot be written.
    pub fn with_compression<P: AsRef<Path>>(
        path: P,
        compression: McapCompression,
    ) -> Result<Self, String> {
        let file = File::create(path.as_ref()).map_err(|error| error.to_string())?;
        let options = WriteOptions::new().profile(MCAP_PROFILE).compression(match compression {
            McapCompression::Zstd => Some(Compression::Zstd),
            McapCompression::None => None,
            McapCompression::Lz4 => Some(Compression::Lz4),
        });
        let writer = Writer::with_options(BufWriter::new(file), options)
            .map_err(|error| error.to_string())?;
        Ok(Self { writer: Some(writer), state: RecorderState::default() })
    }

    /// Records a single sample, declaring schema and channel if its stream, the topic and the
    /// MD5, is first seen. One topic with two schemas is two channels.
    ///
    /// # Errors
    /// Why the sample was refused: a finished recorder, an invalid definition, a second
    /// runtime definition for one stream, or the writer's error.
    pub fn record(&mut self, sample: &RecordSample<'_>) -> Result<(), String> {
        const FINISHED: &str = "the recorder has been finished";
        if self.writer.is_none() {
            return Err(FINISHED.to_string());
        }
        let (schema_definition, runtime_definition) =
            match normalize_runtime_definition(sample.data_type, sample.md5, sample.definition) {
                Ok(definition) => definition,
                Err(cause) => {
                    return Err(format!(
                        "invalid {} definition for {}: {cause}",
                        ROS1_SCHEMA_ENCODING, sample.data_type
                    ));
                }
            };
        let Some(ref mut writer) = self.writer else {
            return Err(FINISHED.to_string());
        };

        let state = &mut self.state;
        let key = (sample.topic.to_owned(), sample.md5.to_ascii_lowercase());
        let (channel_id, sequence) = if let Some(ts) = state.channels.get_mut(&key) {
            if ts.runtime_definition != runtime_definition {
                return Err(format!(
                    "topic '{}' has conflicting runtime definition metadata for MD5 {}",
                    sample.topic, sample.md5
                ));
            }
            let seq = ts.sequence;
            ts.sequence = ts.sequence.saturating_add(1);
            ts.messages = ts.messages.saturating_add(1);
            (ts.channel_id, seq)
        } else {
            let schema_id = writer
                .add_schema(sample.data_type, ROS1_SCHEMA_ENCODING, schema_definition.as_bytes())
                .map_err(|error| error.to_string())?;

            let mut metadata = BTreeMap::new();
            metadata.insert(MD5_METADATA_KEY.to_string(), sample.md5.to_owned());
            if let Some(definition) = &runtime_definition {
                metadata.insert(RUNTIME_DEFINITION_METADATA_KEY.to_owned(), definition.clone());
            }

            let channel_id = writer
                .add_channel(schema_id, sample.topic, ROS1_MESSAGE_ENCODING, &metadata)
                .map_err(|error| error.to_string())?;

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

        writer.write_to_known_channel(&header, sample.bytes).map_err(|error| error.to_string())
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

impl Drop for Recorder {
    fn drop(&mut self) {
        if let Err(error) = self.finish() {
            eprintln!("hypha record: {error}");
        }
    }
}

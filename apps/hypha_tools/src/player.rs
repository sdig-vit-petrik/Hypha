//! Pure core of `hypha play`: opens MCAP containers, resolves schemas & MD5s, and generates playback decisions.

use crate::approx_f64;
use crate::recorder::{
    MD5_METADATA_KEY, RUNTIME_DEFINITION_METADATA_KEY, normalize_runtime_definition, read_policy,
};
use crate::utc_time::UtcRange;
use hypha_sdk::md5::md5_from_definition;
use hypha_sdk::{QosPolicy, StreamKey};
use mcap::records::Record;
use mcap::sans_io::indexed_reader::{IndexedReadEvent, IndexedReader, IndexedReaderOptions};
use mcap::sans_io::linear_reader::{LinearReadEvent, LinearReader, LinearReaderOptions};
use mcap::sans_io::summary_reader::{SummaryReadEvent, SummaryReader, SummaryReaderOptions};
use mcap::{McapResult, Message, Schema, parse_record};
use std::borrow::Cow;
use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::fmt::Display;
use std::fs::File;
use std::io::{self, ErrorKind, SeekFrom};
use std::os::unix::fs::FileExt;
use std::path::Path;
use std::sync::Arc;

/// The message of a read failure in the recording `source`. `chunk_offset` is the file
/// offset of the chunk data the reader was in, when the reader gave one: an MCAP error
/// carries no byte offset of its own.
fn read_failure(source: &str, chunk_offset: Option<u64>, error: impl Display) -> String {
    match chunk_offset {
        Some(offset) => format!("'{source}' (chunk data at offset {offset}): {error}"),
        None => format!("'{source}': {error}"),
    }
}

/// A recording read in bounded pieces at given positions. It is never mapped or held
/// whole: a recording can be larger than memory, and a file that another process cuts
/// short makes a read fail with an error that names the offset, where a mapping would
/// end the process on SIGBUS.
struct Recording {
    /// The path as given, named in every read failure.
    source: String,
    file: File,
    /// The length of the file when it was opened. No read goes past it.
    len: u64,
}

fn widen(n: usize) -> u64 {
    u64::try_from(n).unwrap_or(u64::MAX)
}

impl Recording {
    fn open(path: &Path) -> io::Result<Self> {
        let file = File::open(path)?;
        let len = file.metadata()?.len();
        Ok(Self { source: path.display().to_string(), file, len })
    }

    /// The failure of a read of `len` bytes at `offset`.
    fn read_error(offset: u64, len: usize, error: &io::Error) -> io::Error {
        io::Error::new(error.kind(), format!("cannot read {len} bytes at offset {offset}: {error}"))
    }

    /// Whether `len` bytes at `offset` lie inside the file as it was opened.
    fn contains(&self, offset: u64, len: u64) -> bool {
        offset.checked_add(len).is_some_and(|end| end <= self.len)
    }

    /// Exactly `len` bytes at `offset`. The file ending before them is an error.
    fn read_vec(&self, offset: u64, len: u64) -> io::Result<Vec<u8>> {
        let size = usize::try_from(len).map_err(|_| {
            io::Error::new(
                ErrorKind::InvalidData,
                format!("{len} bytes at offset {offset} do not fit in memory"),
            )
        })?;
        if !self.contains(offset, len) {
            let message = format!(
                "the {len} bytes at offset {offset} lie outside the recording of {} bytes",
                self.len
            );
            return Err(io::Error::new(ErrorKind::InvalidData, message));
        }
        let mut bytes = vec![0_u8; size];
        self.file
            .read_exact_at(&mut bytes, offset)
            .map_err(|error| Self::read_error(offset, size, &error))?;
        Ok(bytes)
    }

    /// How many of `wanted` bytes a reader may take at `offset`: none past the opened length.
    fn within(&self, offset: u64, wanted: usize) -> usize {
        let remaining = usize::try_from(self.len.saturating_sub(offset)).unwrap_or(usize::MAX);
        wanted.min(remaining)
    }

    /// Fills at least one byte of `buffer` from `offset` (the buffer is within the opened
    /// length, see [`within`](Self::within)), or none when it is empty. The file ending
    /// first is an error: it was cut short after it was opened.
    fn read_some(&self, offset: u64, buffer: &mut [u8]) -> io::Result<usize> {
        if buffer.is_empty() {
            return Ok(0);
        }
        loop {
            match self.file.read_at(buffer, offset) {
                Ok(0) => {
                    let ended = io::Error::from(ErrorKind::UnexpectedEof);
                    return Err(Self::read_error(offset, buffer.len(), &ended));
                }
                Ok(read) => return Ok(read),
                Err(error) if error.kind() == ErrorKind::Interrupted => {}
                Err(error) => return Err(Self::read_error(offset, buffer.len(), &error)),
            }
        }
    }

    /// The summary section. The outer error is a failed read; the inner one is a
    /// recording whose summary cannot be parsed. `None` when the recording has no summary.
    fn summary(&self) -> io::Result<McapResult<Option<mcap::Summary>>> {
        let options = SummaryReaderOptions::default().with_file_size(self.len);
        let mut reader = SummaryReader::new_with_options(options);
        let mut position = 0_u64;
        while let Some(event) = reader.next_event() {
            match event {
                Err(error) => return Ok(Err(error)),
                Ok(SummaryReadEvent::SeekRequest(to)) => {
                    let target = match to {
                        SeekFrom::Start(offset) => Some(offset),
                        SeekFrom::End(delta) => self.len.checked_add_signed(delta),
                        SeekFrom::Current(delta) => position.checked_add_signed(delta),
                    };
                    position = target.ok_or_else(|| {
                        io::Error::new(
                            ErrorKind::InvalidInput,
                            "the summary reader seeked before the start",
                        )
                    })?;
                    reader.notify_seeked(position);
                }
                Ok(SummaryReadEvent::ReadRequest(wanted)) => {
                    let read =
                        self.read_some(position, reader.insert(self.within(position, wanted)))?;
                    reader.notify_read(read);
                    position = position.saturating_add(widen(read));
                }
            }
        }
        Ok(Ok(reader.finish()))
    }

    /// Calls `on_message` for every message of the recording in file order, reading
    /// it front to back without an index. A failure of `on_message` is a read failure
    /// of the recording too.
    fn scan_messages<F>(&self, mut on_message: F) -> Result<(), String>
    where
        F: FnMut(&Message<'_>) -> Result<(), String>,
    {
        let fail = |error: &dyn Display| read_failure(&self.source, None, error);
        let options = LinearReaderOptions::default()
            .with_validate_chunk_crcs(true)
            .with_record_length_limit(usize::try_from(self.len).unwrap_or(usize::MAX));
        let mut reader = LinearReader::new_with_options(options);
        let mut position = 0_u64;
        let mut schemas: HashMap<u16, Arc<Schema<'static>>> = HashMap::new();
        let mut channels: HashMap<u16, Arc<mcap::Channel<'static>>> = HashMap::new();
        while let Some(event) = reader.next_event() {
            match event.map_err(|error| fail(&error))? {
                LinearReadEvent::ReadRequest(wanted) => {
                    let buffer = reader.insert(self.within(position, wanted));
                    let read = self.read_some(position, buffer).map_err(|error| fail(&error))?;
                    reader.notify_read(read);
                    position = position.saturating_add(widen(read));
                }
                LinearReadEvent::Record { opcode, data } => {
                    match parse_record(opcode, data).map_err(|error| fail(&error))? {
                        Record::Schema { header, data } => {
                            let schema = Schema {
                                id: header.id,
                                name: header.name,
                                encoding: header.encoding,
                                data: Cow::Owned(data.into_owned()),
                            };
                            define(&mut schemas, header.id, schema, "schema")
                                .map_err(|e| fail(&e))?;
                        }
                        Record::Channel(record) => {
                            let schema = match record.schema_id {
                                0 => None,
                                id => Some(schemas.get(&id).map(Arc::clone).ok_or_else(|| {
                                    fail(&format!(
                                        "channel {} names the unknown schema {id}",
                                        record.id
                                    ))
                                })?),
                            };
                            let channel = mcap::Channel {
                                id: record.id,
                                topic: record.topic,
                                schema,
                                message_encoding: record.message_encoding,
                                metadata: record.metadata,
                            };
                            define(&mut channels, record.id, channel, "channel")
                                .map_err(|e| fail(&e))?;
                        }
                        Record::Message { header, data } => {
                            let channel = channels.get(&header.channel_id).ok_or_else(|| {
                                fail(&format!(
                                    "a message on the undefined channel {}",
                                    header.channel_id
                                ))
                            })?;
                            let message = Message {
                                channel: Arc::clone(channel),
                                sequence: header.sequence,
                                log_time: header.log_time,
                                publish_time: header.publish_time,
                                data,
                            };
                            on_message(&message).map_err(|error| fail(&error))?;
                        }
                        _ => {}
                    }
                }
            }
        }
        Ok(())
    }
}

/// Records `item` under `id`. A second definition of the same id must be identical.
fn define<T: PartialEq>(
    known: &mut HashMap<u16, Arc<T>>,
    id: u16,
    item: T,
    what: &str,
) -> Result<(), String> {
    match known.entry(id) {
        Entry::Vacant(slot) => {
            slot.insert(Arc::new(item));
            Ok(())
        }
        Entry::Occupied(held) if **held.get() == item => Ok(()),
        Entry::Occupied(_) => Err(format!("{what} {id} is defined twice, differently")),
    }
}

/// The summary of the recording at `path`; `None` when it has none.
///
/// # Errors
/// The failed read or the summary that cannot be parsed, as text.
pub(crate) fn read_summary(path: &Path) -> Result<Option<mcap::Summary>, String> {
    let recording = Recording::open(path).map_err(|error| error.to_string())?;
    recording.summary().map_err(|error| error.to_string())?.map_err(|error| error.to_string())
}

/// Resolved metadata for an MCAP channel.
#[derive(Debug, Clone)]
pub struct ChannelResolution {
    /// Topic name.
    pub topic: String,
    /// The stream the channel replays on: its topic and the schema hash of its MD5, 0 when
    /// the channel has none. Two channels of one topic with two MD5s are two streams.
    pub stream: StreamKey,
    /// Data type name.
    pub data_type: String,
    /// 32-hex MD5 digest (empty if unresolved).
    pub md5: String,
    /// Full message definition text.
    pub definition: String,
    /// The largest message of the channel in the recording, from its message
    /// indexes; `None` when the recording has none.
    pub max_payload: Option<usize>,
    /// The service policy the stream was recorded under; `None` when the recording
    /// holds none.
    pub policy: Option<QosPolicy>,
}

/// ROS's own hardcoded convention (tf2's `StaticTransformBroadcaster`). Published latched so a
/// subscriber that attaches after playback moves on still receives it. The recording does not
/// say which topics were latched, so this one is by name.
pub const LATCHED_TOPIC_BY_CONVENTION: &str = "/tf_static";

/// One message of the fallback scan: its log time, its channel and its payload.
type CandidateMessage<'a> = (u64, &'a ChannelResolution, Vec<u8>);

/// A playback decision ready to be published and paced. It borrows the
/// recording; the channel's identity is in [`Player::channels`].
#[derive(Debug, Clone, Copy)]
pub struct PlaybackItem<'a> {
    /// The stream the message is published on.
    pub stream: &'a StreamKey,
    /// Payload bytes.
    pub bytes: &'a [u8],
    /// Delay in nanoseconds relative to previous delivered message.
    pub delay_nanos: u64,
    /// Epoch log time of the message in nanoseconds.
    pub log_time_nanos: u64,
}

/// Bytes of a message record before its data: opcode, record length, channel id,
/// sequence, log time and publish time.
const MESSAGE_RECORD_OVERHEAD: u64 = 1 + 8 + 2 + 4 + 8 + 8;

/// The message index record at `at` in `bytes`, the message-index bytes of one chunk.
fn message_index_at(bytes: &[u8], at: u64) -> Option<mcap::records::MessageIndex> {
    let record = bytes.get(usize::try_from(at).ok()?..)?;
    let (&opcode, rest) = record.split_first()?;
    let (length, rest) = rest.split_first_chunk::<8>()?;
    let body = rest.get(..usize::try_from(u64::from_le_bytes(*length)).ok()?)?;
    match parse_record(opcode, body).ok()? {
        Record::MessageIndex(index) => Some(index),
        _ => None,
    }
}

/// At least the largest message data of each channel, from the message indexes of
/// every chunk. Only the message indexes are read: no chunk is, and none is
/// decompressed. `None` when a chunk has no usable message index.
fn max_payloads(
    recording: &Recording,
    summary: &mcap::Summary,
) -> io::Result<Option<HashMap<u16, usize>>> {
    let mut largest: HashMap<u16, usize> = HashMap::new();
    for chunk in &summary.chunk_indexes {
        // The message indexes of a chunk are contiguous, after the chunk.
        let Some(base) = chunk.message_index_offsets.values().min().copied() else {
            return Ok(None);
        };
        if !recording.contains(base, chunk.message_index_length) {
            return Ok(None);
        }
        let bytes = recording.read_vec(base, chunk.message_index_length)?;
        let mut starts: Vec<(u64, u16)> = Vec::new();
        for (channel, offset) in &chunk.message_index_offsets {
            let Some(index) = offset.checked_sub(base).and_then(|at| message_index_at(&bytes, at))
            else {
                return Ok(None);
            };
            if index.channel_id != *channel {
                return Ok(None);
            }
            starts.extend(index.records.iter().map(|entry| (entry.offset, *channel)));
        }
        starts.sort_unstable();
        let ends =
            starts.iter().skip(1).map(|(offset, _)| *offset).chain([chunk.uncompressed_size]);
        for ((start, channel), end) in starts.iter().zip(ends) {
            let Some(data) = end
                .checked_sub(*start)
                .and_then(|size| size.checked_sub(MESSAGE_RECORD_OVERHEAD))
                .and_then(|data| usize::try_from(data).ok())
            else {
                return Ok(None);
            };
            let entry = largest.entry(*channel).or_default();
            *entry = (*entry).max(data);
        }
    }
    Ok(Some(largest))
}

fn topic_allowed(topics_filter: &[String], topic: &str) -> bool {
    topics_filter.is_empty() || topics_filter.iter().any(|allowed| allowed == topic)
}

fn resolve_runtime_definition(
    topic: &str,
    data_type: &str,
    md5: &str,
    schema_definition: &str,
    runtime_extension: Option<&str>,
) -> Result<String, String> {
    let Some(extended) = runtime_extension else {
        return Ok(schema_definition.to_owned());
    };
    let (canonical, runtime) =
        normalize_runtime_definition(data_type, md5, extended).map_err(|cause| {
            format!("channel '{topic}': invalid runtime definition metadata: {cause}")
        })?;
    if canonical != schema_definition {
        return Err(format!(
            "channel '{topic}': runtime definition metadata does not match its ROS schema"
        ));
    }
    runtime
        .ok_or_else(|| format!("channel '{topic}': runtime definition metadata has no extensions"))
}

/// Core MCAP reader and channel resolver for playback.
#[derive(Default)]
pub struct Player {
    recording: Option<Recording>,
    /// The summary of the recording, read once when it opened; `None` when it has none.
    summary: Option<mcap::Summary>,
    channels: Vec<ChannelResolution>,
    channel_map: HashMap<u16, ChannelResolution>,
    opened: bool,
    error: String,
    total_messages: u64,
    start_log_time_nanos: u64,
    end_log_time_nanos: u64,
}

impl Player {
    /// Opens an MCAP file from path.
    pub fn new<P: AsRef<Path>>(path: P) -> Self {
        // Read in bounded pieces at positions, never mapped: a recording can be larger than
        // memory, and one that is cut short while it is replayed must end the replay with
        // an error, not the process with SIGBUS.
        match Recording::open(path.as_ref()) {
            Ok(recording) => {
                let mut player = Self { recording: Some(recording), ..Self::default() };
                // A recording whose messages cannot be read does not open: a replay
                // would stop at the same point, after publishing part of it.
                match player.resolve_channels() {
                    Ok(()) => player.opened = true,
                    Err(error) => player.error = error,
                }
                player
            }
            Err(e) => Self { error: e.to_string(), ..Self::default() },
        }
    }

    /// Whether the file opened successfully.
    #[must_use]
    pub fn is_open(&self) -> bool {
        self.opened
    }

    /// Open failure error message if `is_open()` is false.
    #[must_use]
    pub fn open_error(&self) -> &str {
        &self.error
    }

    /// Returns list of resolved channels.
    #[must_use]
    pub fn channels(&self) -> &[ChannelResolution] {
        &self.channels
    }

    /// Total messages in recording (if summary available), or 0.
    #[must_use]
    pub fn total_messages(&self) -> u64 {
        self.total_messages
    }

    /// Total duration in seconds, or 0.0.
    #[must_use]
    pub fn duration_seconds(&self) -> f64 {
        if self.end_log_time_nanos >= self.start_log_time_nanos {
            let duration_nanos = self.end_log_time_nanos.saturating_sub(self.start_log_time_nanos);
            approx_f64(duration_nanos) / 1e9
        } else {
            0.0
        }
    }

    /// Resolves the channels from the summary, or from a sequential scan when the
    /// summary is missing or unreadable. A failing scan is an error.
    fn resolve_channels(&mut self) -> Result<(), String> {
        let Some(recording) = self.recording.as_ref() else {
            return Ok(());
        };
        let fail = |error: &dyn Display| read_failure(&recording.source, None, error);

        // A summary that cannot be parsed is no summary: the scan below reads the recording.
        self.summary = recording.summary().map_err(|error| fail(&error))?.ok().flatten();
        let max_payloads = match &self.summary {
            Some(summary) => {
                max_payloads(recording, summary).map_err(|error| fail(&error))?.unwrap_or_default()
            }
            None => HashMap::new(),
        };

        let mut process_channel = |ch: &mcap::Channel<'_>| -> Result<(), String> {
            if self.channel_map.contains_key(&ch.id) {
                return Ok(());
            }

            let (data_type, definition) = if let Some(ref schema) = ch.schema {
                (schema.name.clone(), String::from_utf8_lossy(&schema.data).into_owned())
            } else {
                (String::new(), String::new())
            };

            let mut md5 = ch.metadata.get(MD5_METADATA_KEY).cloned().unwrap_or_default();

            if md5.is_empty()
                && !definition.is_empty()
                && !data_type.is_empty()
                && let Some(derived) = md5_from_definition(&data_type, &definition)
            {
                md5 = derived;
            }

            let definition = resolve_runtime_definition(
                &ch.topic,
                &data_type,
                &md5,
                &definition,
                ch.metadata.get(RUNTIME_DEFINITION_METADATA_KEY).map(String::as_str),
            )?;

            let max_payload = max_payloads.get(&ch.id).copied();
            let schema_hash = hypha_sdk::schema_hash_from_md5(&md5).unwrap_or(0);
            let policy = read_policy(&ch.metadata)
                .map_err(|cause| format!("channel '{}': {cause}", ch.topic))?;
            let resolution = ChannelResolution {
                topic: ch.topic.clone(),
                stream: StreamKey { topic: ch.topic.clone(), schema_hash },
                data_type,
                md5,
                definition,
                max_payload,
                policy,
            };

            self.channels.push(resolution.clone());
            self.channel_map.insert(ch.id, resolution);
            Ok(())
        };

        if let Some(summary) = &self.summary {
            if let Some(stats) = &summary.stats {
                self.total_messages = stats.message_count;
                self.start_log_time_nanos = stats.message_start_time;
                self.end_log_time_nanos = stats.message_end_time;
            }
            // The summary keeps the channels in a hash map: by id, they come in the
            // order the recording made them, the same in every process.
            let mut channels: Vec<_> = summary.channels.iter().collect();
            channels.sort_unstable_by_key(|(id, _)| **id);
            for (_, ch) in channels {
                process_channel(ch.as_ref()).map_err(|error| fail(&error))?;
            }
        } else {
            // Fallback: sequential scan
            recording.scan_messages(|message| process_channel(&message.channel))?;
        }
        Ok(())
    }

    /// One resolved, filtered message read off disk, held only for the
    /// fallback path used by unindexed recordings.
    fn collect_candidate_messages(
        &self,
        topics_filter: &[String],
        range: UtcRange,
    ) -> Result<Vec<CandidateMessage<'_>>, String> {
        let mut candidates: Vec<CandidateMessage<'_>> = Vec::new();

        let Some(recording) = self.recording.as_ref() else {
            return Ok(candidates);
        };
        recording.scan_messages(|m| {
            let Some(ch) = self.channel_map.get(&m.channel.id) else {
                return Ok(());
            };
            let channel_unresolved = ch.md5.is_empty();
            if channel_unresolved || !topic_allowed(topics_filter, &ch.topic) {
                return Ok(());
            }
            if range.contains(m.log_time) {
                candidates.push((m.log_time, ch, m.data.to_vec()));
            }
            Ok(())
        })?;
        Ok(candidates)
    }

    /// Replays through the message index. `Ok(None)` when the recording has no usable
    /// index, so the caller scans it instead.
    fn for_each_indexed_item<F>(
        &self,
        topics_filter: &[String],
        range: UtcRange,
        on_item: &mut F,
    ) -> Result<Option<usize>, String>
    where
        F: FnMut(&PlaybackItem<'_>) -> bool,
    {
        let (Some(recording), Some(summary)) = (self.recording.as_ref(), self.summary.as_ref())
        else {
            return Ok(None);
        };
        let fail = |offset: Option<u64>, error: &dyn Display| {
            read_failure(&recording.source, offset, error)
        };
        if summary.chunk_indexes.is_empty() {
            return Ok(None);
        }
        let mut options = IndexedReaderOptions::default();
        if let Some(start) = range.start() {
            options = options.log_time_on_or_after(start);
        }
        if let Some(end) = range.end() {
            options = options.log_time_before(end);
        }
        let mut reader = IndexedReader::new_with_options(summary, options)
            .map_err(|error| fail(None, &error))?;

        let mut delivered = 0usize;
        let mut previous_log_time = 0u64;
        let mut first = true;
        // The chunk the reader is reading messages from, once it has asked for one.
        let mut current_chunk: Option<u64> = None;
        while let Some(event) = reader.next_event() {
            match event {
                Ok(IndexedReadEvent::Message { header, data }) => {
                    let Some(channel) = self.channel_map.get(&header.channel_id) else {
                        continue;
                    };
                    if channel.md5.is_empty() || !topic_allowed(topics_filter, &channel.topic) {
                        continue;
                    }

                    let delay_nanos = if !first && header.log_time > previous_log_time {
                        header.log_time.saturating_sub(previous_log_time)
                    } else {
                        0
                    };
                    previous_log_time = header.log_time;
                    first = false;

                    let item = PlaybackItem {
                        stream: &channel.stream,
                        bytes: data,
                        delay_nanos,
                        log_time_nanos: header.log_time,
                    };
                    delivered = delivered.saturating_add(1);
                    if !on_item(&item) {
                        break;
                    }
                }
                Ok(IndexedReadEvent::ReadChunkRequest { offset, length }) => {
                    current_chunk = Some(offset);
                    let chunk = recording
                        .read_vec(offset, widen(length))
                        .map_err(|error| fail(None, &error))?;
                    reader
                        .insert_chunk_record_data(offset, &chunk)
                        .map_err(|error| fail(Some(offset), &error))?;
                }
                Err(error) => {
                    return Err(fail(current_chunk, &error));
                }
            }
        }

        Ok(Some(delivered))
    }

    /// Iterate over the requested UTC window in log-time order.
    /// Start is inclusive; end is exclusive. An unbounded range selects every message.
    /// A window that starts after the recording does, first delivers the last message
    /// before its start of the latched topic (`/tf_static`), stamped at the start: a
    /// subscriber needs that one message, which the recording holds only once.
    ///
    /// Returns the number of messages delivered to `on_item`.
    /// # Errors
    /// Returns the read failure, or the open failure when the recording did not open.
    pub fn for_each_item<F>(
        &self,
        topics_filter: &[String],
        range: UtcRange,
        mut on_item: F,
    ) -> Result<usize, String>
    where
        F: FnMut(&PlaybackItem<'_>) -> bool,
    {
        if !self.opened {
            return Err(self.error.clone());
        }
        let mut delivered = 0_usize;
        if let Some(start) = range.start() {
            for (stream, bytes) in self.latched_before(topics_filter, start)? {
                let item = PlaybackItem {
                    stream: &stream,
                    bytes: &bytes,
                    delay_nanos: 0,
                    log_time_nanos: start,
                };
                delivered = delivered.saturating_add(1);
                if !on_item(&item) {
                    return Ok(delivered);
                }
            }
        }
        Ok(delivered.saturating_add(self.for_each_in_range(topics_filter, range, on_item)?))
    }

    /// The last message of each stream of the latched topic stamped before `start`.
    fn latched_before(
        &self,
        topics_filter: &[String],
        start: u64,
    ) -> Result<Vec<(StreamKey, Vec<u8>)>, String> {
        let mut last: Vec<(StreamKey, Vec<u8>)> = Vec::new();
        if start == 0 || !topic_allowed(topics_filter, LATCHED_TOPIC_BY_CONVENTION) {
            return Ok(last);
        }
        let before = UtcRange::new(None, Some(start))?;
        let latched = [LATCHED_TOPIC_BY_CONVENTION.to_owned()];
        self.for_each_in_range(&latched, before, |item| {
            let bytes = item.bytes.to_vec();
            match last.iter_mut().find(|(stream, _)| stream == item.stream) {
                Some((_, held)) => *held = bytes,
                None => last.push((item.stream.clone(), bytes)),
            }
            true
        })?;
        Ok(last)
    }

    /// [`for_each_item`](Self::for_each_item) for the window alone.
    fn for_each_in_range<F>(
        &self,
        topics_filter: &[String],
        range: UtcRange,
        mut on_item: F,
    ) -> Result<usize, String>
    where
        F: FnMut(&PlaybackItem<'_>) -> bool,
    {
        if let Some(delivered) = self.for_each_indexed_item(topics_filter, range, &mut on_item)? {
            return Ok(delivered);
        }

        let mut candidates = self.collect_candidate_messages(topics_filter, range)?;
        candidates.sort_by_key(|(log_time, _channel, _bytes)| *log_time);

        let mut delivered: usize = 0;
        let mut previous_log_time = 0u64;
        let mut first = true;

        for (log_time, channel, bytes) in candidates {
            let delay_nanos = if !first && log_time > previous_log_time {
                log_time.saturating_sub(previous_log_time)
            } else {
                0
            };
            previous_log_time = log_time;
            first = false;

            let item = PlaybackItem {
                stream: &channel.stream,
                bytes: &bytes,
                delay_nanos,
                log_time_nanos: log_time,
            };

            delivered = delivered.saturating_add(1);
            if !on_item(&item) {
                break;
            }
        }

        Ok(delivered)
    }
}

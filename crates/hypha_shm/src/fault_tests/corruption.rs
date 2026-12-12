//! A faulty peer writes into the shared words (#593 item 3, `docs/failure-analysis.md`,
//! `docs/architecture/shm-transport.md`). Every subscriber maps a publisher's control part writable, and every endpoint the
//! stream's control segment, so a faulty process of the domain can write any value there.
//! The payload a subscriber maps read-only (SHM-D2).
//!
//! Each row writes one kind of word, then the publisher sends and the subscriber receives.
//! The transport must return, give a bounded error, or lose samples; never panic, never
//! read outside a mapping, never wait. Every row ends in a signal: an error, a refused
//! frame, a counter, a logged warning, or silence. What it delivers goes through the frame
//! checks of `hypha_core`, as in a node: a repeated or reordered frame is refused there.
//! Silence looks the same as a publisher that stopped, which the input supervision of
//! `hypha_cycle` turns into `Stale` (`hypha_cycle/tests/input_supervision.rs`).

use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::frame_validation::FrameValidator;
use hypha_core::port::PortError;
use hypha_core::port::qos::DEFAULT_QUEUE;
use hypha_testkit::unique_name;

use super::{SCHEMA_HASH, Schedule, send, spec};
use crate::layout::{
    PUBLISHER_MAGIC, SegmentShape, control, publisher_entry, segment, subscriber_entry,
};
use crate::ring::RING_HEADER_WORDS;
use crate::{Publisher, Subscriber, Transport};

/// The depth of the subscriber's queue.
const DEPTH: usize = 4;

/// What the endpoints do after a row's write.
struct Expect {
    /// The result of each send after the write.
    send: Result<(), PortError>,
    /// The sequences the subscriber's frame checks accept: 1 and 2 were queued before the
    /// write, 3 and 4 sent after it, 5 after a receive.
    accepted: &'static [u64],
    /// The frames the checks refuse.
    refused: u64,
    /// Wake-ups the publisher could not send.
    failed_wakeups: u64,
    /// What a subscriber that joins after the write gets of frame 6.
    newcomer: Result<&'static [u64], PortError>,
    /// Part of the warning the write leads to, if any.
    warns: Option<&'static str>,
}

const INTACT: Expect = Expect {
    send: Ok(()),
    accepted: &[1, 2, 3, 4, 5],
    refused: 0,
    failed_wakeups: 0,
    newcomer: Ok(&[6]),
    warns: None,
};

/// The warning of SHM-R5.
const EMPTIED: Option<&str> = Some("held words no send or receive leaves");

/// One row: its name, the write, and what follows.
type Row = (&'static str, fn(&Publisher, &Subscriber), Expect);

#[test]
#[expect(clippy::too_many_lines, reason = "one table, a row for each kind of word")]
fn a_peer_that_writes_into_the_shared_words_costs_samples_never_the_process() {
    let rows: [Row; 14] = [
        // SHM-R5: the publisher empties the ring at its next send; 1 and 2 are lost.
        (
            "ring head past its tail",
            |p, s| ring_word(p, s, 1, |head| head.wrapping_add(9)),
            Expect { accepted: &[3, 4, 5], warns: EMPTIED, ..INTACT },
        ),
        (
            "ring tail far ahead",
            |p, s| ring_word(p, s, 2, |tail| tail.wrapping_add(1 << 40)),
            Expect { accepted: &[3, 4, 5], warns: EMPTIED, ..INTACT },
        ),
        // A slot outside the pool is skipped; the slots of 1 and 2 stay held until the
        // subscriber is reclaimed.
        (
            "ring entries name no slot",
            |p, s| ring_entries(p, s, |_| u64::MAX),
            Expect {
                accepted: &[3, 4, 5],
                warns: Some("a ring named a slot outside its pool"),
                ..INTACT
            },
        ),
        // The boundary: the first index past the pool is outside it too.
        (
            "ring entries name the first slot past the pool",
            |p, s| {
                let past = u64::try_from(p.pool().1).expect("the slot count");
                ring_entries(p, s, move |_| past);
            },
            Expect {
                accepted: &[3, 4, 5],
                warns: Some("a ring named a slot outside its pool"),
                ..INTACT
            },
        ),
        // Both entries name the slot of 1: its second delivery is a repetition.
        (
            "ring entries name one slot twice",
            |p, s| ring_entries(p, s, |_| 0),
            Expect { accepted: &[1, 3, 4, 5], refused: 1, ..INTACT },
        ),
        // The subscriber reads only a ring set up for its generation: silence.
        (
            "ring generation",
            |p, s| ring_word(p, s, 0, |generation| generation ^ 0xFF),
            Expect { accepted: &[], ..INTACT },
        ),
        // Every slot seems held: each loan is refused at once (FSR-06), never waited for. A
        // later subscriber takes a slot past the port's regions: the next loan replaces the
        // port, and the frame of the new port arrives.
        (
            "every mask bit set",
            |p, _| masks(p, u64::MAX),
            Expect {
                send: Err(PortError::PoolExhausted),
                accepted: &[1, 2],
                newcomer: Ok(&[6]),
                ..INTACT
            },
        ),
        // The slots of 1 and 2 seem free: 3 and 4 are written into them, each is read twice,
        // and each second read is a repetition.
        (
            "every mask bit cleared",
            |p, _| masks(p, 0),
            Expect { accepted: &[3, 4, 5], refused: 2, ..INTACT },
        ),
        (
            "subscriber depth",
            |_, s| {
                entry_word(s, subscriber_entry::DEPTH, u64::MAX);
                header_word(s, control::SUBSCRIBER_EPOCH, |epoch| epoch.wrapping_add(1));
            },
            INTACT,
        ),
        // The publisher sets the ring up for a generation the subscriber does not hold.
        (
            "subscriber generation",
            |_, s| {
                entry_word(s, subscriber_entry::GENERATION, 0xDEAD);
                header_word(s, control::SUBSCRIBER_EPOCH, |epoch| epoch.wrapping_add(1));
            },
            Expect { accepted: &[], ..INTACT },
        ),
        // The wake-up goes to a WaitSet that does not exist, once; then it stays pending.
        (
            "subscriber waker",
            |_, s| entry_word(s, subscriber_entry::WAKER, 0xDEAD_BEEF),
            Expect { failed_wakeups: 1, ..INTACT },
        ),
        // The table names a port that does not exist: a subscriber skips it, and no longer
        // finds the publisher's own. Silence, until a later subscriber takes a slot past the
        // port's regions: the publisher places a new port, and its frame arrives.
        (
            "publisher port",
            |_, s| {
                publisher_word(s, publisher_entry::PORT, u64::MAX);
                header_word(s, control::PUBLISHER_EPOCH, |epoch| epoch.wrapping_add(1));
            },
            Expect { accepted: &[], newcomer: Ok(&[6]), ..INTACT },
        ),
        // A subscriber maps a port at its first receive and checks its shape then: both
        // subscribers skip this one with a warning. Silence, until a later subscriber takes a
        // slot past the port's regions: the next loan replaces the port, and its frame arrives.
        (
            "segment header",
            |p, _| {
                p.with_segment(|segment| store(segment.control_words(), segment::SLOTS, u64::MAX));
            },
            Expect {
                accepted: &[],
                newcomer: Ok(&[6]),
                warns: Some("cannot be read and is skipped"),
                ..INTACT
            },
        ),
        // A control segment is read by its shape at open: a later opener is refused (22).
        (
            "control header",
            |_, s| header_word(s, control::SUBSCRIBERS, |_| u64::MAX),
            Expect { newcomer: Err(PortError::Backend(22)), ..INTACT },
        ),
    ];
    let log = Log::capture();
    for (name, write, expect) in rows {
        let logged_before = log.text().len();
        let run = unique_name(&format!("corruption_{}", name.replace(' ', "_")));
        let topic = format!("/{run}");
        let transport = Transport::with_name(&run).expect("a transport");
        let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
        let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
        let checks = FrameValidator::new(Some(SCHEMA_HASH));
        for sequence in [1, 2] {
            send(&publisher, 1, sequence).expect("a send");
        }
        let failed_before = crate::failed_notifications();

        write(&publisher, &subscriber);
        let mut sent = vec![send(&publisher, 1, 3), send(&publisher, 1, 4)];
        let mut accepted = Vec::new();
        let mut refused = 0;
        receive(&subscriber, &checks, &mut accepted, &mut refused);
        sent.push(send(&publisher, 1, 5));
        receive(&subscriber, &checks, &mut accepted, &mut refused);

        assert!(sent.iter().all(|result| *result == expect.send), "{name}: the sends {sent:?}");
        assert_eq!(accepted, expect.accepted, "{name}: the accepted sequences");
        assert_eq!(refused, expect.refused, "{name}: the refused frames");
        let failed = crate::failed_notifications().wrapping_sub(failed_before);
        assert_eq!(failed, expect.failed_wakeups, "{name}: the failed wake-ups");

        let newcomer = transport.subscribe(&spec(&topic, DEPTH)).map(|newcomer| {
            let _ = send(&publisher, 1, 6);
            let (mut accepted, mut refused) = (Vec::new(), 0);
            receive(
                &newcomer,
                &FrameValidator::new(Some(SCHEMA_HASH)),
                &mut accepted,
                &mut refused,
            );
            accepted
        });
        assert_eq!(newcomer, expect.newcomer.map(<[u64]>::to_vec), "{name}: a later subscriber");
        let logged = log.text().split_off(logged_before);
        match expect.warns {
            Some(warning) => assert!(logged.contains(warning), "{name}: the log holds {logged:?}"),
            None => assert!(!logged.contains("WARN"), "{name}: an unexpected warning {logged:?}"),
        }
    }
}

/// A segment of `shape` that is whole and sparse, as a faulty peer writes one: a header
/// that agrees with itself and a file of the right length, nothing else.
fn rogue_segment(directory: &std::path::Path, port: u64, shape: SegmentShape, max_payload: usize) {
    use std::os::unix::fs::FileExt as _;

    let file = std::fs::File::create(directory.join(format!("p{port}"))).expect("a file");
    file.set_len(u64::try_from(shape.total_bytes()).expect("a length")).expect("a sparse file");
    let header = [
        (segment::MAGIC, PUBLISHER_MAGIC),
        (segment::SLOTS, word(shape.slots)),
        (segment::SLOT_SIZE, word(shape.slot_size)),
        (segment::SUBSCRIBERS, word(shape.subscribers)),
        (segment::RING_CAPACITY, word(shape.ring_capacity)),
        (segment::PAYLOAD_OFFSET, word(shape.payload_offset())),
        (segment::SUB_REGION_BYTES, word(shape.sub_region_bytes())),
        (segment::MAX_PAYLOAD, word(max_payload)),
    ];
    for (index, value) in header {
        let at = u64::try_from(index.saturating_mul(8)).expect("an offset");
        file.write_all_at(&value.to_le_bytes(), at).expect("a header word");
    }
}

/// A subscriber trusts no shape a publisher segment states about itself (#679): a segment
/// whose subscriber slots or ring capacity differ from the stream's control segment is
/// refused at its first read, however well its header agrees with its length. The sparse
/// row would otherwise let one receive pop a ring of a million entries.
#[test]
fn a_segment_that_states_another_shape_than_its_stream_is_refused() {
    let log = Log::capture();
    let run = unique_name("corruption_shape");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("a transport");
    let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
    let (shape, max_payload) = publisher.with_segment(|s| (*s.shape(), s.max_payload()));
    let rows = [
        ("ring capacity above the depth", SegmentShape { ring_capacity: 1 << 20, ..shape }),
        (
            "ring capacity one above",
            SegmentShape { ring_capacity: shape.ring_capacity + 1, ..shape },
        ),
        (
            "ring capacity one below",
            SegmentShape { ring_capacity: shape.ring_capacity - 1, ..shape },
        ),
        ("one subscriber slot fewer", SegmentShape { subscribers: shape.subscribers - 1, ..shape }),
    ];
    let directory =
        subscriber.with_entry(|control, _| control.directory().to_owned()).expect("an entry");
    for (offset, (name, rogue)) in (1_u64..).zip(rows) {
        let port = publisher.port_id() + offset * 1000;
        rogue_segment(&directory, port, rogue, max_payload);
        subscriber.with_entry(|table, _| {
            let at = control::HEADER_WORDS.saturating_add(control::TEXT_WORDS);
            store(table.words(), at.saturating_add(publisher_entry::PORT), port);
        });
        header_word(&subscriber, control::PUBLISHER_EPOCH, |epoch| epoch.wrapping_add(1));
        assert!(subscriber.try_receive().expect("a receive").is_none(), "{name}");
        assert!(!subscriber.maps_port(port), "{name}: the segment is mapped");
        let line = format!("publisher port {port} cannot be read and is skipped");
        assert!(log.text().contains(&line), "{name}: no line holds '{line}'");
    }
}

/// A ring full of entries that name no slot costs one receive at most as many pops as the
/// subscriber's depth, and one line, not one line for each entry (SHM-R5, #679). The ring
/// holds the whole capacity of the stream, deeper than the subscriber's queue.
#[test]
fn a_ring_of_bad_entries_costs_a_receive_its_depth_in_pops_and_one_line() {
    let log = Log::capture();
    let run = unique_name("corruption_pops");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("a transport");
    let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send");
    let capacity = publisher.with_segment(|segment| segment.shape().ring_capacity);
    assert!(capacity > DEPTH, "the ring is deeper than the subscriber's queue");
    ring_entries(&publisher, &subscriber, |_| u64::MAX);
    ring_word(&publisher, &subscriber, 1, |_| 0);
    ring_word(&publisher, &subscriber, 2, |_| word(DEFAULT_QUEUE));

    assert!(subscriber.try_receive().expect("a receive").is_none());
    let head = || {
        let index = subscriber.with_entry(|_, index| index).expect("an entry");
        publisher.with_segment(|segment| {
            let shape = segment.shape();
            let at = shape.sub_ring_word(index).expect("ring offset");
            segment.control_words()[at + 1].load(Ordering::Acquire)
        })
    };
    assert_eq!(head(), word(DEPTH), "the pops of one receive");
    let line = "a ring named a slot outside its pool";
    let lines = log.text().lines().filter(|l| l.contains(line) && l.contains(&topic)).count();
    assert_eq!(lines, 1, "the lines of one receive");
}

/// The transport's log, written to a file of its own for the tests of this process.
struct Log(std::path::PathBuf);

impl Log {
    fn capture() -> Self {
        static FILE: std::sync::OnceLock<std::path::PathBuf> = std::sync::OnceLock::new();
        let file = FILE.get_or_init(|| {
            let directory =
                std::env::temp_dir().join(format!("hypha_corruption_{}", std::process::id()));
            std::fs::create_dir_all(&directory).expect("a log directory");
            let table: toml::Table = "console = false\n[sink.main]\npath = \"transport.log\"\n"
                .parse()
                .expect("a table");
            let prepared = hypha_log::prepare(&table, &directory.join("node.toml")).expect("a log");
            hypha_log::commit(prepared).expect("a committed log");
            directory.join("transport.log")
        });
        Self(file.clone())
    }

    fn text(&self) -> String {
        std::fs::read_to_string(&self.0).unwrap_or_default()
    }
}

/// Any value in any shared word, from a fixed seed: a fuzz run that gives the same cases on
/// every run. Each case writes up to four words of the publisher's control part or the
/// stream's control segment, then sends, receives and subscribes again. Every call returns
/// a result the API documents, and every frame the checks accept is a whole frame.
#[test]
fn any_value_in_any_shared_word_gives_a_documented_result() {
    let mut schedule = Schedule(0x593);
    let run = unique_name("corruption_sweep");
    let transport = Transport::with_name(&run).expect("a transport");
    for case in 0..400 {
        let topic = format!("/{run}/{case}");
        let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
        let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
        let checks = FrameValidator::new(Some(SCHEMA_HASH));
        let _ = send(&publisher, 1, 1);
        for _ in 0..=schedule.below(4) {
            let value = match schedule.below(4) {
                0 => 0,
                1 => u64::MAX,
                2 => schedule.below(16),
                _ => schedule.below(1 << 32) << 32 | schedule.below(1 << 32),
            };
            let in_segment = schedule.below(2) == 0;
            let words = |pick: &mut Schedule, words: &[AtomicU64]| {
                let length = u64::try_from(words.len()).expect("a length");
                store(words, usize::try_from(pick.below(length)).expect("an index"), value);
            };
            if in_segment {
                publisher.with_segment(|segment| words(&mut schedule, segment.control_words()));
            } else {
                subscriber.with_entry(|table, _| words(&mut schedule, table.words()));
            }
        }
        let (mut accepted, mut refused) = (Vec::new(), 0);
        for sequence in 2..=4 {
            let sent = send(&publisher, 1, sequence);
            assert!(
                matches!(sent, Ok(()) | Err(PortError::PoolExhausted)),
                "case {case}: a send gave {sent:?}"
            );
            receive_some(&subscriber, &checks, &mut accepted, &mut refused, case);
        }
        assert!(accepted.is_sorted_by(|a, b| a < b), "case {case}: accepted {accepted:?}");
        let _ = transport.subscribe(&spec(&topic, DEPTH)).map(|newcomer| {
            let _ = send(&publisher, 1, 5);
            receive_some(
                &newcomer,
                &FrameValidator::new(Some(SCHEMA_HASH)),
                &mut Vec::new(),
                &mut 0,
                case,
            );
        });
    }
}

/// Like [`receive`], but a receive may also report the borrow limit.
fn receive_some(
    subscriber: &Subscriber,
    checks: &FrameValidator,
    accepted: &mut Vec<u64>,
    refused: &mut u64,
    case: u64,
) {
    loop {
        let sample = match subscriber.try_receive() {
            Ok(Some(sample)) => sample,
            Ok(None) => return,
            Err(error) => {
                assert_eq!(error, PortError::BorrowLimit, "case {case}: a receive failed");
                return;
            }
        };
        let header = sample.header();
        match checks.validate(sample.topic_code(), &header, sample.payload()) {
            Ok(_) => accepted.push(header.metadata.sequence),
            Err(_) => *refused = refused.wrapping_add(1),
        }
    }
}

/// Take every pending sample through the frame checks.
fn receive(
    subscriber: &Subscriber,
    checks: &FrameValidator,
    accepted: &mut Vec<u64>,
    refused: &mut u64,
) {
    while let Some(sample) = subscriber.try_receive().expect("a receive") {
        let header = sample.header();
        match checks.validate(sample.topic_code(), &header, sample.payload()) {
            Ok(_) => accepted.push(header.metadata.sequence),
            Err(_) => *refused = refused.wrapping_add(1),
        }
    }
}

/// Replace word `index` of `words` by `value`.
/// `n` as a shared-memory word.
fn word(n: usize) -> u64 {
    u64::try_from(n).expect("a usize fits in a u64")
}

fn store(words: &[AtomicU64], index: usize, value: u64) {
    words[index].store(value, Ordering::Release);
}

/// Change word `field` of the subscriber's ring in the publisher's segment: 0 the
/// generation, 1 the head, 2 the tail.
fn ring_word(publisher: &Publisher, subscriber: &Subscriber, field: usize, change: fn(u64) -> u64) {
    let index = subscriber.with_entry(|_, index| index).expect("an entry");
    publisher.with_segment(|segment| {
        let shape = segment.shape();
        let at = shape.sub_ring_word(index).expect("ring offset");
        let word = &segment.control_words()[at.saturating_add(field)];
        word.store(change(word.load(Ordering::Acquire)), Ordering::Release);
    });
}

/// Change every entry of the subscriber's ring.
fn ring_entries(publisher: &Publisher, subscriber: &Subscriber, change: impl Fn(u64) -> u64) {
    let index = subscriber.with_entry(|_, index| index).expect("an entry");
    publisher.with_segment(|segment| {
        let shape = segment.shape();
        let at = shape.sub_ring_word(index).expect("ring offset");
        let entries = at.saturating_add(RING_HEADER_WORDS)..at.saturating_add(shape.ring_words());
        for word in &segment.control_words()[entries] {
            word.store(change(word.load(Ordering::Acquire)), Ordering::Release);
        }
    });
}

/// Set every publisher flag word and every subscriber hold-bitset word to `value`.
fn masks(publisher: &Publisher, value: u64) {
    publisher.with_segment(|segment| {
        let shape = segment.shape();
        let words = segment.control_words();
        let pub_flags =
            shape.pub_flags_at()..shape.pub_flags_at().saturating_add(shape.pub_flag_words());
        for word in &words[pub_flags] {
            word.store(value, Ordering::Release);
        }
        for sub in 0..shape.subscribers {
            let start = shape.sub_holds_word(sub).expect("holds offset");
            for word in &words[start..start.saturating_add(shape.hold_words())] {
                word.store(value, Ordering::Release);
            }
        }
    });
}

/// Set word `field` of the subscriber's own table entry.
fn entry_word(subscriber: &Subscriber, field: usize, value: u64) {
    subscriber.with_entry(|table, index| {
        store(table.subscriber_words(index).expect("the entry"), field, value);
    });
}

/// Set word `field` of the first publisher table entry.
fn publisher_word(subscriber: &Subscriber, field: usize, value: u64) {
    subscriber.with_entry(|table, _| {
        let at = control::HEADER_WORDS.saturating_add(control::TEXT_WORDS);
        store(table.words(), at.saturating_add(field), value);
    });
}

/// Change header word `index` of the stream's control segment.
fn header_word(subscriber: &Subscriber, index: usize, change: fn(u64) -> u64) {
    subscriber.with_entry(|table, _| {
        let word = &table.words()[index];
        word.store(change(word.load(Ordering::Acquire)), Ordering::Release);
    });
}

/// SHM-D2: a subscriber maps only its own page-aligned control region writable (`rw-s`) and
/// the publisher's payload slots read-only (`r--s`). It maps neither page 0 (segment header +
/// publisher loan/latch flags) nor any other subscriber's control page.
// Linux only: reads mapping offsets and permissions from `/proc/self/maps`.
#[cfg(target_os = "linux")]
#[test]
fn a_subscriber_maps_only_its_own_control_page_writable_and_slots_read_only() {
    let run = unique_name("corruption_maps");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("a transport");
    let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
    let sub_index = subscriber.with_entry(|_, index| index).expect("an entry");
    let file = format!("/p{}", publisher.port_id());
    let (sub_offset, sub_bytes, payload_offset) = publisher.with_segment(|segment| {
        let shape = segment.shape();
        (
            shape.sub_offset(sub_index).expect("sub offset"),
            shape.sub_region_bytes(),
            shape.payload_offset(),
        )
    });
    let file_maps = || -> Vec<(usize, usize, String)> {
        let maps = std::fs::read_to_string("/proc/self/maps").expect("the mappings");
        maps.lines()
            .filter(|line| line.ends_with(&file))
            .filter_map(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                let (start, end) = fields.first()?.split_once('-')?;
                let len = usize::from_str_radix(end, 16)
                    .ok()?
                    .saturating_sub(usize::from_str_radix(start, 16).ok()?);
                let at = usize::from_str_radix(fields.get(2)?, 16).ok()?;
                let perms = (*fields.get(1)?).to_owned();
                Some((at, len, perms))
            })
            .collect()
    };
    let before = file_maps();
    send(&publisher, 1, 1).expect("a send");
    let sample = subscriber.try_receive().expect("a receive").expect("a sample");
    let mut added = file_maps();
    for entry in &before {
        let index = added.iter().position(|seen| seen == entry).expect("the publisher's map");
        added.remove(index);
    }
    added.sort_by_key(|(at, _, _)| *at);
    assert_eq!(added.len(), 2, "exactly two mappings added for subscriber: {added:?}");
    assert_eq!(
        (added[0].0, added[0].1, added[0].2.as_str()),
        (sub_offset, sub_bytes, "rw-s"),
        "subscriber maps only its own control page(s) writable (not page 0 or peers)"
    );
    assert_eq!(
        (added[1].0, added[1].2.as_str()),
        (payload_offset, "r--s"),
        "subscriber maps payload slots read-only"
    );
    drop(sample);
}

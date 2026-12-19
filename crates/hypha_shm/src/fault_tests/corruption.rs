//! A faulty peer writes into the shared words (#593 item 3, `docs/failure-analysis.md`,
//! `docs/architecture/shm-transport.md`). Every subscriber maps its own region of a
//! publisher's port writable, and every endpoint the stream's control segment, so a faulty
//! process of the domain can write any value there. Slot chunks a subscriber maps read-only
//! (SHM-D2); a peer with write access to `/dev/shm` can still rewrite a chunk's file.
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
    INDEX_SPACE, RING_WORDS, SLOT_CHUNK_MAGIC, chunk, control, entry, publisher_entry,
    subscriber_entry,
};
use crate::ring::RING_HEADER_WORDS;
use crate::{Publisher, Subscriber, Transport};

/// The depth of the subscriber's queue.
const DEPTH: usize = 4;

/// What the endpoints do after a row's write.
pub(super) struct Expect {
    /// The result of each send after the write.
    pub(super) send: Result<(), PortError>,
    /// The sequences the subscriber's frame checks accept: 1 and 2 were queued before the
    /// write, 3 and 4 sent after it, 5 after a receive.
    pub(super) accepted: &'static [u64],
    /// The frames the checks refuse.
    pub(super) refused: u64,
    /// Wake-ups the publisher could not send.
    pub(super) failed_wakeups: u64,
    /// What a subscriber that joins after the write gets of frame 6.
    pub(super) newcomer: Result<&'static [u64], PortError>,
    /// Part of the warning the write leads to, if any.
    pub(super) warns: Option<&'static str>,
}

pub(super) const INTACT: Expect = Expect {
    send: Ok(()),
    accepted: &[1, 2, 3, 4, 5],
    refused: 0,
    failed_wakeups: 0,
    newcomer: Ok(&[6]),
    warns: None,
};

/// The warning of a ring entry that names no chunk or slot of its port (SHM-R5).
pub(super) const NO_CHUNK: &str = "a ring named a chunk or a slot its publisher does not hold";

/// The warning of SHM-R5.
pub(super) const EMPTIED: Option<&str> = Some("held words no send or receive leaves");

/// One row: its name, the write, and what follows.
pub(super) type Row = (&'static str, fn(&Publisher, &Subscriber), Expect);

#[test]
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
        // A chunk the port does not hold is skipped; the slots of 1 and 2 stay held until
        // the subscriber is reclaimed.
        (
            "ring entries name no chunk",
            |p, s| ring_entries(p, s, |_| u64::MAX),
            Expect { accepted: &[3, 4, 5], warns: Some(NO_CHUNK), ..INTACT },
        ),
        // The boundary: the first index past the base chunk is outside it.
        (
            "ring entries name the first slot past their chunk",
            |p, s| {
                let base = p.chunks()[0];
                ring_entries(p, s, move |_| entry(base.serial, base.slots));
            },
            Expect { accepted: &[3, 4, 5], warns: Some(NO_CHUNK), ..INTACT },
        ),
        // Both entries name the slot of 1: its second delivery is a repetition.
        (
            "ring entries name one slot twice",
            |p, s| {
                let base = p.chunks()[0];
                ring_entries(p, s, move |_| entry(base.serial, 0));
            },
            Expect { accepted: &[1, 3, 4, 5], refused: 1, ..INTACT },
        ),
        // The subscriber reads only a ring set up for its generation: silence.
        (
            "ring generation",
            |p, s| ring_word(p, s, 0, |generation| generation ^ 0xFF),
            Expect { accepted: &[], ..INTACT },
        ),
        // A hold bit counts only for a slot the publisher handed out (SHM-P5, #949): the
        // bits of every other slot stop no loan, and nobody loses a frame.
        ("every hold bit set", |p, _| p.set_all_holds(u64::MAX), INTACT),
        // The slots of 1 and 2 seem free: 3 and 4 are written into them, each is read twice,
        // and each second read is a repetition.
        (
            "every hold bit cleared",
            |p, _| p.set_all_holds(0),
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
        // The publisher admits a generation the subscriber does not hold: silence.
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
        // The table names a port that does not exist: a subscriber finds no region of it,
        // and no longer finds the publisher's own. Silence, for a later subscriber too.
        (
            "publisher port",
            |_, s| {
                publisher_word(s, publisher_entry::PORT, u64::MAX);
                header_word(s, control::PUBLISHER_EPOCH, |epoch| epoch.wrapping_add(1));
            },
            Expect { accepted: &[], newcomer: Ok(&[]), ..INTACT },
        ),
        // A subscriber maps a chunk at the first entry that names it and checks its header
        // then: the entries of the base chunk are skipped with a warning; those of the
        // subscriber's own chunk arrive.
        (
            "slot chunk header",
            |p, _| chunk_word(p, chunk::SLOTS, u64::MAX),
            // The skipped entries let go of their slots, so 5 and the later subscriber's 6 take
            // base slots again.
            Expect { accepted: &[4], newcomer: Ok(&[]), warns: Some(NO_CHUNK), ..INTACT },
        ),
        // A control segment is read by its shape at open: a later opener is refused (22).
        (
            "control header",
            |_, s| header_word(s, control::SUBSCRIBERS, |_| u64::MAX),
            Expect { newcomer: Err(PortError::Backend(22)), ..INTACT },
        ),
    ];
    run_rows(rows);
}

/// Run each row on a transport of its own: two frames, the write, three more frames, and the
/// checks of its [`Expect`].
pub(super) fn run_rows(rows: impl IntoIterator<Item = Row>) {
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

/// Write a slot chunk of port `port` and serial `serial` into `directory` as a faulty peer
/// writes one: a header that agrees with itself where `header` says so, sparse.
fn rogue_chunk(
    directory: &std::path::Path,
    port: u64,
    serial: u64,
    header: &[(usize, u64)],
    len: u64,
) {
    use std::os::unix::fs::FileExt as _;

    let path = crate::chunk::slot_chunk_path(directory, port, serial);
    let file = std::fs::File::create(path).expect("a file");
    file.set_len(len).expect("a sparse file");
    for &(index, value) in header {
        let at = u64::try_from(index.saturating_mul(8)).expect("an offset");
        file.write_all_at(&value.to_le_bytes(), at).expect("a header word");
    }
}

/// A subscriber trusts no shape a slot chunk states about itself (#679): a chunk of another
/// port or serial, past the index space, of slots smaller than a frame header, or shorter
/// than its slots is refused at the entry that names it, which is skipped. The sparse rows
/// would otherwise let a receive read past the mapping.
#[test]
fn a_chunk_that_states_another_shape_is_refused() {
    let log = Log::capture();
    let run = unique_name("corruption_shape");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("a transport");
    let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send");
    drop(subscriber.try_receive().expect("a receive"));
    let port = publisher.port_id();
    let directory =
        subscriber.with_entry(|control, _| control.directory().to_owned()).expect("an entry");
    let index = subscriber.with_entry(|_, index| index).expect("an entry");
    let whole = |serial: u64| {
        vec![
            (chunk::MAGIC, SLOT_CHUNK_MAGIC),
            (chunk::PORT, port),
            (chunk::SERIAL, serial),
            (chunk::BASE, 0),
            (chunk::SLOTS, 4),
            (chunk::SLOT_SIZE, 64),
            (chunk::MAX_PAYLOAD, 8),
        ]
    };
    let changed = |serial: u64, field: usize, value: u64| {
        let mut header = whole(serial);
        header.retain(|(at, _)| *at != field);
        header.push((field, value));
        header
    };
    let rows: [(&str, usize, u64, u64); 6] = [
        ("no magic", chunk::MAGIC, 0, 4096),
        ("another port", chunk::PORT, port + 1, 4096),
        ("another serial", chunk::SERIAL, 7, 4096),
        ("past the index space", chunk::BASE, word(INDEX_SPACE), 4096),
        ("slots smaller than a header", chunk::SLOT_SIZE, 8, 4096),
        ("shorter than its slots", chunk::SLOTS, 4, 100),
    ];
    for (serial, (name, field, value, len)) in (900_u64..).zip(rows) {
        rogue_chunk(&directory, port, serial, &changed(serial, field, value), len);
        publisher.with_ring(index, |ring| ring.push(4, entry(serial, 0), |_| {})).expect("a ring");
        assert!(subscriber.try_receive().expect("a receive").is_none(), "{name}");
        assert!(!subscriber.mapped_chunks(port).contains(&serial), "{name}: the chunk is mapped");
    }
    let lines = log.text();
    for what in ["has no slot chunk magic", "has another layout", "is shorter than its slots"] {
        assert!(lines.contains(what), "no line holds '{what}'");
    }
}

/// A ring full of entries that name no chunk costs one receive at most as many pops as the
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
    let capacity = crate::layout::RING_CAPACITY;
    assert!(capacity > DEPTH, "the ring is deeper than the subscriber's queue");
    ring_entries(&publisher, &subscriber, |_| u64::MAX);
    ring_word(&publisher, &subscriber, 1, |_| 0);
    ring_word(&publisher, &subscriber, 2, |_| word(DEFAULT_QUEUE));

    assert!(subscriber.try_receive().expect("a receive").is_none());
    let head = || {
        let index = subscriber.with_entry(|_, index| index).expect("an entry");
        publisher.with_region(index, |words| words[1].load(Ordering::Acquire)).expect("a ring")
    };
    assert_eq!(head(), word(DEPTH), "the pops of one receive");
    let line = NO_CHUNK;
    let lines = log.text().lines().filter(|l| l.contains(line) && l.contains(&topic)).count();
    assert_eq!(lines, 1, "the lines of one receive");
}

/// SHM-P5 (#949): a subscriber that takes every entry off its ring and never clears a hold
/// bit holds more than its queue and the borrow limit allow. The publisher expels it. Every
/// loan succeeds, a second subscriber receives every frame, and the expelled subscriber is
/// served again once it is created again.
#[test]
fn a_subscriber_that_never_lets_go_is_expelled_and_costs_nobody_else() {
    const SENDS: u64 = 64;
    let log = Log::capture();
    let run = unique_name("corruption_holds");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("a transport");
    let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
    let faulty = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
    let healthy = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
    let slot = faulty.with_entry(|_, index| index).expect("an entry");
    let checks = FrameValidator::new(Some(SCHEMA_HASH));
    let (mut accepted, mut refused) = (Vec::new(), 0);
    for sequence in 1..=SENDS {
        send(&publisher, 1, sequence).expect("a loan and a send");
        // The faulty subscriber: a pop that keeps its hold bit.
        let _ = publisher.with_ring(slot, |ring| ring.pop().is_some());
        receive(&healthy, &checks, &mut accepted, &mut refused);
    }
    assert_eq!(accepted, (1..=SENDS).collect::<Vec<_>>(), "the healthy subscriber's frames");
    assert_eq!(refused, 0);
    assert_eq!(publisher.admitted() & crate::layout::slot_bit(slot), 0, "it is expelled");
    assert!(faulty.try_receive().expect("a receive").is_none(), "an expelled ring gives nothing");
    let line = format!("topic '{topic}': subscriber slot {slot}");
    assert!(log.text().contains(&line), "no line holds '{line}'");

    drop(faulty);
    let again = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
    send(&publisher, 1, SENDS + 1).expect("a send");
    let (mut accepted, mut refused) = (Vec::new(), 0);
    receive(&again, &FrameValidator::new(Some(SCHEMA_HASH)), &mut accepted, &mut refused);
    assert_eq!(accepted, [SENDS + 1], "a subscriber created again is served");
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
/// every run. Each case writes up to four words of the subscriber's region or the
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
                let index = subscriber.with_entry(|_, index| index).expect("an entry");
                publisher.with_region(index, |region| words(&mut schedule, region));
            } else {
                subscriber.with_entry(|table, _| words(&mut schedule, table.words()));
            }
        }
        let (mut accepted, mut refused) = (Vec::new(), 0);
        for sequence in 2..=4 {
            let sent = send(&publisher, 1, sequence);
            assert!(matches!(sent, Ok(())), "case {case}: a send gave {sent:?}");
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

/// Change word `field` of the subscriber's ring in its region: 0 the generation, 1 the
/// head, 2 the tail.
fn ring_word(publisher: &Publisher, subscriber: &Subscriber, field: usize, change: fn(u64) -> u64) {
    let index = subscriber.with_entry(|_, index| index).expect("an entry");
    publisher
        .with_region(index, |words| {
            let word = &words[field];
            word.store(change(word.load(Ordering::Acquire)), Ordering::Release);
        })
        .expect("a region");
}

/// Change every entry of the subscriber's ring.
fn ring_entries(publisher: &Publisher, subscriber: &Subscriber, change: impl Fn(u64) -> u64) {
    let index = subscriber.with_entry(|_, index| index).expect("an entry");
    publisher
        .with_region(index, |words| {
            for word in &words[RING_HEADER_WORDS..RING_WORDS] {
                word.store(change(word.load(Ordering::Acquire)), Ordering::Release);
            }
        })
        .expect("a region");
}

/// Write word `field` of the base chunk's header in its file, as a peer with write access
/// to `/dev/shm` can.
fn chunk_word(publisher: &Publisher, field: usize, value: u64) {
    use std::os::unix::fs::FileExt as _;

    let directory = publisher.shared().control.directory().to_path_buf();
    let serial = publisher.chunks()[0].serial;
    let path = crate::chunk::slot_chunk_path(&directory, publisher.port_id(), serial);
    let file = std::fs::OpenOptions::new().write(true).open(path).expect("the chunk");
    let at = u64::try_from(field.saturating_mul(8)).expect("an offset");
    file.write_all_at(&value.to_le_bytes(), at).expect("a header word");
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

/// SHM-D2: a subscriber maps only its own region of the port writable (`rw-s`), the file of
/// its slot and generation, and each slot chunk read-only (`r--s`). It maps no other
/// subscriber's region.
// Linux only: reads mapping offsets and permissions from `/proc/self/maps`.
#[cfg(target_os = "linux")]
#[test]
fn a_subscriber_maps_only_its_own_region_writable_and_slots_read_only() {
    let run = unique_name("corruption_maps");
    let topic = format!("/{run}");
    let transport = Transport::with_name(&run).expect("a transport");
    let publisher = transport.publish(&spec(&topic, DEPTH)).expect("a publisher");
    let others: Vec<_> =
        (0..2).map(|_| transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber")).collect();
    let subscriber = transport.subscribe(&spec(&topic, DEPTH)).expect("a subscriber");
    let slot = subscriber.with_entry(|_, index| index).expect("an entry");
    assert_eq!(slot, 2, "the third slot");
    let generation = subscriber
        .with_entry(|table, index| table.subscriber(index).expect("its entry").generation)
        .expect("an entry");
    let prefix = format!("/p{}.", publisher.port_id());
    let file_maps = || -> Vec<(String, usize, usize, String)> {
        let maps = std::fs::read_to_string("/proc/self/maps").expect("the mappings");
        maps.lines()
            .filter_map(|line| {
                let fields: Vec<&str> = line.split_whitespace().collect();
                let path = *fields.get(5)?;
                let name = &path[path.rfind(&prefix)?.saturating_add(1)..];
                let (start, end) = fields.first()?.split_once('-')?;
                let len = usize::from_str_radix(end, 16)
                    .ok()?
                    .saturating_sub(usize::from_str_radix(start, 16).ok()?);
                let at = usize::from_str_radix(fields.get(2)?, 16).ok()?;
                Some((name.to_owned(), at, len, (*fields.get(1)?).to_owned()))
            })
            .collect()
    };
    send(&publisher, 1, 1).expect("a send");
    for other in &others {
        drop(other.try_receive().expect("a receive"));
    }
    let before = file_maps();
    let sample = subscriber.try_receive().expect("a receive").expect("a sample");
    let mut added = file_maps();
    for entry in &before {
        let index = added.iter().position(|seen| seen == entry).expect("an earlier map");
        added.remove(index);
    }
    added.sort();
    let stride = crate::layout::region_bytes(crate::chunk::page());
    let serial = publisher.chunks()[0].serial;
    let base_chunk = format!("p{}.s{serial}", publisher.port_id());
    let region = format!("p{}.g2-{generation}", publisher.port_id());
    assert_eq!(added.len(), 2, "two mappings added for the subscriber: {added:?}");
    assert_eq!(
        (added[0].0.as_str(), added[0].1, added[0].2, added[0].3.as_str()),
        (region.as_str(), 0, stride, "rw-s"),
        "its own region alone, writable"
    );
    assert_eq!(
        (added[1].0.as_str(), added[1].1, added[1].3.as_str()),
        (base_chunk.as_str(), 0, "r--s"),
        "the slot chunk read-only"
    );
    drop(sample);
}

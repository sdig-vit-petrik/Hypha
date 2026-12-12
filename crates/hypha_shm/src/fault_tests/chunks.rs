//! A port grows by adding a chunk and shrinks by releasing one; mapped memory never moves
//! (`docs/architecture/shm-transport.md` §6.5, §6.6). These
//! tests run in one process: the cross-process ones are in `chunks_process`. Each drives
//! steady time with a test clock and counts; loss is what the subscriber sees, the gaps in
//! the sequences it receives.

use std::os::unix::fs::MetadataExt as _;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::{PayloadCapacity, PortError};
use hypha_testkit::unique_name;

use super::{clocked, send, spec, whole_frame};
use crate::chunk::{CREATED, inject_refusals, injected_left};
use crate::layout::GrowthStatus;
use crate::test_log::{install, logged_count};
use crate::{Publisher, Subscriber, Transport};

const SECOND: u64 = 1_000_000_000;

/// A test clock at 1 s.
fn clock() -> Arc<AtomicU64> {
    Arc::new(AtomicU64::new(SECOND))
}

/// Advance `clock` by `nanos`.
fn advance(clock: &AtomicU64, nanos: u64) {
    clock.fetch_add(nanos, Ordering::AcqRel);
}

/// What one subscriber saw of one publisher: the frames it took, the sequences it missed,
/// and whether the order held.
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq)]
pub(super) struct Seen {
    pub(super) received: u64,
    /// The subscriber's missing sequences: the gaps between the frames it took.
    pub(super) loss: u64,
    pub(super) last: u64,
}

impl Seen {
    /// Take every pending sample of `subscriber`, each a whole frame later than the last.
    pub(super) fn drain(&mut self, subscriber: &Subscriber) {
        for sequence in sequences(subscriber) {
            self.take(sequence);
        }
    }

    pub(super) fn take(&mut self, sequence: u64) {
        assert!(sequence > self.last, "{sequence} after {}", self.last);
        self.loss = self.loss.saturating_add(sequence.saturating_sub(self.last).saturating_sub(1));
        self.last = sequence;
        self.received = self.received.saturating_add(1);
    }
}

/// The files of port `port` in the stream of `subscriber`, by name, with the bytes each
/// reserves of `/dev/shm`.
fn port_files(directory: &std::path::Path, port: u64) -> Vec<(String, u64)> {
    let mut files: Vec<(String, u64)> = std::fs::read_dir(directory)
        .expect("the stream")
        .flatten()
        .filter_map(|entry| {
            let name = entry.file_name().into_string().ok()?;
            (crate::chunk::port_of_name(&name) == Some(port))
                .then(|| (name, entry.metadata().expect("metadata").blocks().saturating_mul(512)))
        })
        .collect();
    files.sort();
    files
}

/// The sequences of every pending sample of `subscriber`, each a whole frame.
pub(super) fn sequences(subscriber: &Subscriber) -> Vec<u64> {
    std::iter::from_fn(|| subscriber.try_receive().expect("a receive"))
        .map(|sample| {
            let header = sample.header();
            hypha_wire::frame::verify(sample.topic_code(), &header, sample.payload())
                .expect("a whole frame");
            header.metadata.sequence
        })
        .collect()
}

fn directory_of(publisher: &Publisher) -> std::path::PathBuf {
    publisher.shared().control.directory().to_path_buf()
}

/// §4.4, §5, §9 rows 1 to 4: a growth the system refuses (a full `/dev/shm`, no memory, no
/// descriptor, as injected at the chunk's creation) stops the admission of the new
/// subscriber and never a send to an admitted one. Every send succeeds, the admitted
/// subscriber misses no sequence, the new one waits and sees one waiting publisher, the
/// publisher warns once and stores the cause, and it tries again after 1, 2, 4 s of steady
/// time, never at a loan. Once the cause goes and the next try is due, it is admitted.
#[test]
fn t3_a_refused_growth_stops_a_join_never_a_send() {
    install();
    for status in [GrowthStatus::NoSpace, GrowthStatus::NoMemory, GrowthStatus::NoDescriptor] {
        let clock = clock();
        let name = unique_name("chunks_full");
        let transport = clocked(&name, &clock);
        let topic = format!("/{name}");
        let admitted = transport.subscribe(&spec(&topic, 8)).expect("a subscriber");
        let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
        send(&publisher, 1, 1).expect("the send that admits the first subscriber");
        let mut seen = Seen::default();
        seen.drain(&admitted);

        inject_refusals(u32::MAX, status);
        let late = transport.subscribe(&spec(&topic, 8)).expect("a later subscriber");
        for sequence in 2..=2001 {
            send(&publisher, 1, sequence).expect("a send to an admitted subscriber");
            seen.drain(&admitted);
            if sequence % 10 == 0 {
                advance(&clock, SECOND);
            }
        }
        // Each try makes two files on its own, the region and the queue, and both are refused.
        let tries = (u32::MAX - injected_left()) / 2;
        // 200 s of steady time: tries at 0, 1, 3, 7, 15, 31, 63, 95, 127, 159, 191 s.
        assert_eq!(tries, 11, "{status:?}: the tries go by steady time, not by the loans");
        assert_eq!((seen.received, seen.loss), (2001, 0), "{status:?}: the admitted one");
        assert_eq!(late.waiting_publishers(), 1, "{status:?}: the new one waits");
        assert_eq!(late.try_receive().expect("a receive").map(|_| ()), None);
        assert_eq!(publisher.waiting_subscribers(), 1);
        let status_word = publisher.shared().control.status(publisher.shared().entry);
        assert_eq!(status_word, Some(status), "the table names the cause");
        let warning = format!("topic '{topic}': the publisher cannot admit a subscriber");
        assert_eq!(logged_count(log::Level::Warn, &warning), 4, "{status:?}: one a minute");

        inject_refusals(0, status);
        send(&publisher, 1, 2002).expect("a send before the next try is due");
        assert_eq!(late.waiting_publishers(), 1, "no try before it is due");
        advance(&clock, 32 * SECOND);
        send(&publisher, 1, 2003).expect("the send whose loan admits it");
        assert_eq!(late.waiting_publishers(), 0, "{status:?}: admitted at the next due try");
        let first = late.try_receive().expect("a receive").expect("its first frame");
        assert_eq!(whole_frame(&first).1, 2003, "its stream starts at its admission");
        assert_eq!(publisher.shared().control.status(publisher.shared().entry), None);
        let line = format!("topic '{topic}': the publisher grew its port after");
        assert_eq!(logged_count(log::Level::Info, &line), 1, "one line once it grew again");
    }
}

/// §5: a subscriber that leaves may free space, so the next try is due a second after the
/// last, not at the end of its wait.
#[test]
fn t3_a_leave_makes_the_next_try_due_a_second_after_the_last() {
    let clock = clock();
    let name = unique_name("chunks_leave");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
    let leaver = transport.subscribe(&spec(&topic, 8)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send");
    inject_refusals(u32::MAX, GrowthStatus::NoSpace);
    let late = transport.subscribe(&spec(&topic, 8)).expect("a later subscriber");
    // Each try makes two files on its own, the region and the queue.
    let tries = || (u32::MAX - injected_left()) / 2;
    send(&publisher, 1, 2).expect("a send");
    assert_eq!(tries(), 1, "a try at the join; the next after 1 s");
    advance(&clock, 7 * SECOND);
    send(&publisher, 1, 3).expect("a send");
    assert_eq!(tries(), 2, "a try at 7 s; the next after 2 s more");
    advance(&clock, 3 * SECOND);
    send(&publisher, 1, 4).expect("a send");
    assert_eq!(tries(), 3, "a try at 10 s; the next after 4 s more, at 14 s");
    drop(leaver);
    advance(&clock, SECOND);
    inject_refusals(0, GrowthStatus::NoSpace);
    send(&publisher, 1, 5).expect("a send");
    assert_eq!(late.waiting_publishers(), 0, "admitted a second after the leave");
}

/// §6: an unowned chunk and an emptied rank's region go after 10 s of steady time once
/// free, never before; a subscriber that reconnects within the 10 s at the same depth
/// adopts its old chunk and its rank's region, and no file is made.
#[test]
fn a_reconnect_within_10_s_reuses_its_chunk_and_a_leave_releases_it_after() {
    let clock = clock();
    let name = unique_name("chunks_shrink");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
    let directory = directory_of(&publisher);
    let port = publisher.port_id();
    let idle = port_files(&directory, port);
    assert_eq!(idle.len(), 1, "the base chunk alone: {idle:?}");

    let subscriber = transport.subscribe(&spec(&topic, 8)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send");
    let joined = port_files(&directory, port);
    assert_eq!(joined.len(), 3, "the base, the subscriber's chunk and its region: {joined:?}");
    drop(subscriber);

    let made = CREATED.load(Ordering::Relaxed);
    advance(&clock, 5 * SECOND);
    let back = transport.subscribe(&spec(&topic, 8)).expect("the subscriber again");
    send(&publisher, 1, 2).expect("a send");
    assert_eq!(CREATED.load(Ordering::Relaxed), made, "the reconnect made no file");
    assert_eq!(port_files(&directory, port), joined, "it reuses its chunk and region");
    assert_eq!(whole_frame(&back.try_receive().expect("a receive").expect("a frame")).1, 2);
    drop(back);

    send(&publisher, 1, 3).expect("a send that sees the leave");
    advance(&clock, 10 * SECOND - 1);
    publisher.housekeep();
    assert_eq!(port_files(&directory, port), joined, "nothing goes before 10 s");
    advance(&clock, 1);
    publisher.housekeep();
    assert_eq!(port_files(&directory, port), idle, "the chunk and the region went");
    assert_eq!(publisher.pool(), (3, 3), "the port is its base chunk again");
}

/// §4.2: a growable publisher's loan above its slots adds one chunk of the next power of
/// two that holds the base and every admitted subscriber's queue. The subscribers keep
/// their rings: every frame sent before and after arrives, in order, and the old class's
/// chunks go once drained.
#[test]
fn a_class_growth_adds_one_chunk_and_the_old_class_drains_and_goes() {
    let clock = clock();
    let name = unique_name("chunks_class");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 4).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(64);
    let publisher = transport.publish(&growable).expect("a publisher");
    let subscribers: Vec<Subscriber> =
        (0..3).map(|_| transport.subscribe(&spec(&topic, 4)).expect("a subscriber")).collect();
    send(&publisher, 1, 1).expect("a send");
    send(&publisher, 1, 2).expect("a send");
    let before = publisher.chunks();
    assert_eq!(before.len(), 4, "the base and three queues");
    super::storm::send_sized(&publisher, 1, 3, 1000).expect("a loan that grows the class");
    let after = publisher.chunks();
    let grown: Vec<_> =
        after.iter().filter(|chunk| chunk.slot_size > before[0].slot_size).collect();
    assert_eq!(grown.len(), 4, "a base and a queue each in the new class: {after:?}");
    assert_eq!(grown.iter().filter(|chunk| chunk.base_chunk && chunk.slots == 3).count(), 1);
    let owners: Vec<u64> =
        grown.iter().filter(|chunk| !chunk.base_chunk).map(|c| c.owners).collect();
    assert_eq!(owners, [0b1, 0b10, 0b100], "each queue owned by its subscriber");
    assert!(grown.iter().all(|chunk| chunk.base_chunk || chunk.slots == 4 + 2));
    for subscriber in &subscribers {
        let sequences = sequences(subscriber);
        assert_eq!(sequences, [1, 2, 3], "every frame, in order, across the growth");
    }
    send(&publisher, 1, 4).expect("a send in the new class");
    publisher.housekeep();
    let left = publisher.chunks();
    assert!(left.iter().all(|chunk| chunk.slot_size == grown[0].slot_size), "{left:?}");
}

/// §2.1, §6, §9 row 7: a subscriber that never lets its samples go pins two slots; it alone
/// stops: the publisher's sends succeed, another subscriber misses nothing, and the held
/// samples stay readable.
#[test]
fn a_reader_that_holds_samples_forever_stops_alone() {
    let name = unique_name("chunks_hold");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let holder = transport.subscribe(&spec(&topic, 4)).expect("a holder");
    let other = transport.subscribe(&spec(&topic, 4)).expect("another subscriber");
    send(&publisher, 1, 1).expect("a send");
    send(&publisher, 1, 2).expect("a send");
    let held: Vec<_> =
        (0..2).map(|_| holder.try_receive().expect("a receive").expect("a sample")).collect();
    let mut seen = Seen::default();
    for sequence in 3..=500 {
        send(&publisher, 1, sequence).expect("a send never waits for the holder");
        seen.drain(&other);
    }
    assert_eq!(seen.loss, 0, "the other subscriber misses nothing");
    assert_eq!(holder.try_receive().err(), Some(PortError::BorrowLimit), "it alone stops");
    assert_eq!(held.iter().map(|sample| whole_frame(sample).1).collect::<Vec<_>>(), [1, 2]);
}

/// §6.4, T6: a latched sample stays in its slot across ten growths, a class growth and a
/// shrink, and each subscriber that joins later gets the same bytes once; no subscriber gets
/// it twice.
#[test]
fn t6_a_latched_sample_survives_growth_and_shrink_and_reaches_each_late_reader_once() {
    let clock = clock();
    let name = unique_name("chunks_latch");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let latched = spec(&topic, 4)
        .latched()
        .with_payload_capacity(PayloadCapacity::Growable)
        .with_initial_payload(64);
    let publisher = transport.publish(&latched).expect("a publisher");
    send(&publisher, 1, 7).expect("the latched sample");
    let mut readers: Vec<Subscriber> = Vec::new();
    for round in 0..10 {
        let reader = transport.subscribe(&spec(&topic, 4)).expect("a late subscriber");
        transport.replay_latched();
        assert_eq!(super::drain(&reader), [7], "round {round}: the latched sample, once");
        for earlier in &readers {
            assert!(super::drain(earlier).is_empty(), "round {round}: no second copy");
        }
        readers.push(reader);
    }
    drop(publisher.loan(1000).expect("a class growth, nothing sent"));
    readers.clear();
    transport.replay_latched();
    advance(&clock, 20 * SECOND);
    publisher.housekeep();
    let late = transport.subscribe(&spec(&topic, 4)).expect("a subscriber after the shrink");
    transport.replay_latched();
    let samples: Vec<_> = std::iter::from_fn(|| late.try_receive().expect("a receive")).collect();
    assert_eq!(samples.len(), 1, "the latched sample, once");
    assert_eq!(whole_frame(&samples[0]), (1, 7), "the same bytes");
}

/// T7: a subscriber that drains one sample in three has a full queue: each eviction is a
/// missing sequence it sees, so its loss is what was sent less what it received.
#[test]
fn t7_a_slow_reader_s_loss_is_what_was_sent_less_what_it_received() {
    let name = unique_name("chunks_evict");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let slow = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    let mut seen = Seen::default();
    let sent = 3000_u64;
    for sequence in 1..=sent {
        send(&publisher, 1, sequence).expect("a send");
        if sequence % 3 == 0
            && let Some(sample) = slow.try_receive().expect("a receive")
        {
            seen.take(whole_frame(&sample).1);
        }
    }
    seen.drain(&slow);
    assert!(seen.loss > 0, "the queue overflowed");
    assert_eq!(seen.loss, sent - seen.received, "every frame is received or a missing sequence");
}

/// T8, §7: the files of a port reserve, and its publisher maps, exactly what `qos::port_bytes`
/// states, for subscribers that came before the publisher and after it, over depths and
/// payloads; on 4 KiB pages a port past index 16128 reserves the second page of each region.
#[cfg(target_os = "linux")]
#[test]
fn t8_a_port_reserves_and_maps_what_port_bytes_states() {
    let page = crate::chunk::page();
    // The last case's port ends one index past 16128: the second page of each region is
    // reserved for it, and only for it.
    let mut edge = vec![256; 62];
    edge.push(128);
    let cases: [(Vec<usize>, usize, bool); 8] = [
        (vec![], 64, false),
        (vec![32], 64, false),
        (vec![32], 64, true),
        (vec![4; 3], 1000, true),
        (vec![256; 5], 64, false),
        (vec![2; 2], 100_000, true),
        (vec![256; 63], 64, false),
        (edge, 64, true),
    ];
    for (depths, payload, readers_first) in cases {
        let (readers, depth) = (depths.len(), depths.first().copied().unwrap_or(1));
        let clock = clock();
        let name = unique_name("chunks_size");
        let transport = clocked(&name, &clock);
        let topic = format!("/{name}");
        let bounded = spec(&topic, depth).with_payload_capacity(PayloadCapacity::Bounded(payload));
        let early: Vec<Subscriber> = if readers_first {
            depths.iter().map(|d| transport.subscribe(&spec(&topic, *d)).expect("a sub")).collect()
        } else {
            Vec::new()
        };
        let publisher = transport.publish(&bounded).expect("a publisher");
        let late: Vec<Subscriber> = if readers_first {
            Vec::new()
        } else {
            depths.iter().map(|d| transport.subscribe(&spec(&topic, *d)).expect("a sub")).collect()
        };
        drop(publisher.loan(1).expect("the loan that admits them"));
        assert!(publisher.waiting_slots().is_empty(), "every subscriber is admitted");
        let expected = crate::qos::port_bytes(&depths, 2, payload, page);
        if depths.len() == 63 && depths.last() == Some(&128) {
            assert_eq!(expected.slots, crate::layout::high_index(page) + 1, "just past the edge");
        }
        let directory = directory_of(&publisher);
        let label = format!("{readers} of depth {depth}, {payload} bytes, first {readers_first}");
        let reserved: u64 =
            port_files(&directory, publisher.port_id()).iter().map(|(_, bytes)| bytes).sum();
        assert_eq!(reserved, expected.shm, "{label}: /dev/shm");
        drop(early);
        drop(late);
        let maps = std::fs::read_to_string("/proc/self/maps").expect("the mappings");
        let stream = directory.to_string_lossy().into_owned();
        let mapped: u64 = maps
            .lines()
            .filter(|line| line.contains(&stream))
            .filter_map(|line| {
                let (start, end) = line.split_whitespace().next()?.split_once('-')?;
                let start = u64::from_str_radix(start, 16).ok()?;
                u64::from_str_radix(end, 16).ok()?.checked_sub(start)
            })
            .sum();
        assert_eq!(mapped, expected.publisher_maps, "{label}: the publisher's mappings");
    }
}

/// T12, §2.2: on 4 KiB pages a region reserves its first page until a chunk takes an index
/// whose hold word lies on the second; that page is reserved before the chunk is made.
#[test]
fn t12_the_second_page_of_each_region_is_reserved_before_an_index_needs_it() {
    let page = crate::chunk::page();
    if crate::layout::region_stride(page) <= page {
        return;
    }
    let name = unique_name("chunks_high");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 256)).expect("a publisher");
    let directory = directory_of(&publisher);
    let rank0 = || {
        let path = crate::chunk::region_chunk_path(&directory, publisher.port_id(), 0);
        std::fs::metadata(path).expect("rank 0").blocks().saturating_mul(512)
    };
    let mut readers = vec![transport.subscribe(&spec(&topic, 256)).expect("a subscriber")];
    drop(publisher.loan(1).expect("a loan"));
    assert_eq!(rank0(), u64::try_from(page).expect("a page"), "the first page alone");
    while readers.len() < 63 {
        readers.push(transport.subscribe(&spec(&topic, 256)).expect("a subscriber"));
        drop(publisher.loan(1).expect("a loan"));
    }
    let top = publisher.chunks().iter().map(|chunk| chunk.base + chunk.slots).max();
    assert!(top > Some(crate::layout::high_index(page)), "a chunk reaches past index 16128");
    let stride = crate::layout::region_stride(page);
    assert_eq!(rank0(), u64::try_from(stride).expect("a stride"), "the whole region");
}

/// T12, §5: a full record table releases its oldest free unowned chunk to make room for a
/// join; with no chunk free to go, the join waits and the cause is the table.
#[test]
fn t12_a_full_record_table_releases_the_oldest_free_unowned_chunk() {
    let clock = clock();
    let name = unique_name("chunks_table");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 1)).expect("a publisher");
    for depth in 1..=127 {
        let reader = transport.subscribe(&spec(&topic, depth)).expect("a subscriber");
        drop(publisher.loan(1).expect("a loan that admits it"));
        drop(reader);
    }
    assert_eq!(publisher.chunks().len(), 128, "the base and 127 unowned chunks of 10 s");
    let oldest = publisher.chunks()[1].serial;
    let reader = transport.subscribe(&spec(&topic, 200)).expect("one more");
    drop(publisher.loan(1).expect("a loan"));
    assert!(publisher.waiting_slots().is_empty(), "admitted");
    let serials: Vec<u64> = publisher.chunks().iter().map(|chunk| chunk.serial).collect();
    assert!(!serials.contains(&oldest), "the oldest free unowned chunk went: {serials:?}");
    assert_eq!(serials.len(), 128);
    drop(reader);
}

/// T12, §4.2, §9 row 5: a class growth that finds no room (here the chunk table: two classes
/// of 63 queues and an older one pinned by held samples) fails that loan alone, with the
/// cause in the table, while the admitted subscribers keep every frame sent; once the samples
/// that pinned the old class go, the next due try grows.
#[test]
fn t12_a_class_growth_with_no_room_fails_that_loan_alone() {
    let clock = clock();
    let name = unique_name("chunks_space");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let growable =
        spec(&topic, 256).with_payload_capacity(PayloadCapacity::Growable).with_initial_payload(8);
    let publisher = transport.publish(&growable).expect("a publisher");
    let readers: Vec<Subscriber> =
        (0..63).map(|_| transport.subscribe(&spec(&topic, 256)).expect("a subscriber")).collect();
    send(&publisher, 1, 1).expect("a send");
    send(&publisher, 1, 2).expect("a send");
    let held: Vec<_> = readers[1..]
        .iter()
        .flat_map(|reader| [reader.try_receive(), reader.try_receive()])
        .map(|sample| sample.expect("a receive").expect("a sample"))
        .collect();
    super::storm::send_sized(&publisher, 1, 3, 1000).expect("the first class growth");
    let refused = super::storm::send_sized(&publisher, 1, 4, 3000);
    assert_eq!(refused, Err(PortError::ResourceLimit), "the second finds no room");
    let shared = publisher.shared();
    assert_eq!(shared.control.status(shared.entry), Some(GrowthStatus::TableFull));
    super::storm::send_sized(&publisher, 1, 4, 1000).expect("a send that fits the class");
    let mut seen = Seen::default();
    seen.drain(&readers[0]);
    assert_eq!((seen.received, seen.loss), (4, 0), "frames 1 to 4, nothing missed");
    drop(held);
    assert_eq!(
        super::storm::send_sized(&publisher, 1, 5, 3000),
        Err(PortError::ResourceLimit),
        "no try before the next is due"
    );
    advance(&clock, SECOND);
    super::storm::send_sized(&publisher, 1, 5, 3000).expect("the due try grows");
    drop(readers);
}

/// §4.1, T5 in one process: four threads send on one publisher while other threads join
/// and leave. An admitted subscriber whose queue never overflows sees each round's frames
/// strictly increasing and with no gap.
#[test]
fn t5_sender_threads_with_joins_and_leaves_keep_one_sequence_with_no_gap() {
    let name = unique_name("chunks_threads");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher =
        transport.publish(&spec(&topic, 256).with_loaned_samples(4)).expect("a publisher");
    let reader = transport.subscribe(&spec(&topic, 256)).expect("the reader");
    drop(publisher.loan(1).expect("the loan that admits it"));
    let sequence = AtomicU64::new(0);
    let mut seen = Seen::default();
    for round in 0..20 {
        std::thread::scope(|scope| {
            for _ in 0..4 {
                scope.spawn(|| {
                    for _ in 0..60 {
                        let mut loan = publisher.loan(8).expect("a loan");
                        loan.as_mut_bytes().fill(0);
                        let metadata = hypha_wire::frame::FrameMetadata {
                            schema_hash: super::SCHEMA_HASH,
                            publisher_id: 1,
                            sequence: 0,
                            transport_sent_nanos: super::steady_nanos().expect("a stamp"),
                            framework_sent_nanos: 0,
                        };
                        loan.send_frame_sequenced(metadata, 0, || {
                            sequence.fetch_add(1, Ordering::AcqRel).saturating_add(1)
                        })
                        .expect("a send");
                    }
                });
            }
            for _ in 0..2 {
                scope.spawn(|| {
                    for _ in 0..8 {
                        let joined = transport.subscribe(&spec(&topic, 2)).expect("a join");
                        drop(joined.try_receive());
                        transport.replay_latched();
                    }
                });
            }
        });
        while let Some(sample) = reader.try_receive().expect("a receive") {
            seen.take(sample.header().metadata.sequence);
        }
        assert_eq!(seen.loss, 0, "round {round}: no gap");
    }
    assert_eq!(seen.received, 20 * 240);
}

/// A loan that finds another thread making the files a waiting subscriber needs waits for
/// that growth: its frame then reaches the subscriber, which was in the table before it. A
/// loan that went on would send while the subscriber waits, and the subscriber would miss a
/// frame sent after it subscribed (the runtime test of four senders lost one this way).
#[test]
fn a_loan_waits_for_another_thread_s_admission_so_no_frame_misses_a_subscriber() {
    use crate::publisher::GROWTH_WAITS;

    let name = unique_name("chunks_wait");
    let transport = Transport::with_name(&name).expect("a transport");
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 8)).expect("a publisher");
    let subscriber = transport.subscribe(&spec(&topic, 8)).expect("a subscriber");
    let held = publisher.hold_growth();
    let before = GROWTH_WAITS.load(Ordering::Relaxed);
    std::thread::scope(|scope| {
        let sender = scope.spawn(|| send(&publisher, 1, 1).expect("a send"));
        let mut looks = 0_u64;
        while GROWTH_WAITS.load(Ordering::Relaxed) == before {
            looks += 1;
            assert!(looks < 10_000_000, "the loan went on while another thread grew");
            std::thread::yield_now();
        }
        assert!(!sender.is_finished(), "the loan waits for the growth");
        drop(held);
        sender.join().expect("the sender");
    });
    assert_eq!(sequences(&subscriber), [1], "the frame reached the subscriber");
}

/// §6.5: a region whose rank had a subscriber again is kept 10 s from the rank's last leave,
/// not from an earlier one: the idle timer starts again when the rank is active.
#[test]
fn a_region_is_kept_10_s_from_its_rank_s_last_leave() {
    let clock = clock();
    let name = unique_name("chunks_region_idle");
    let transport = clocked(&name, &clock);
    let topic = format!("/{name}");
    let publisher = transport.publish(&spec(&topic, 4)).expect("a publisher");
    let first = transport.subscribe(&spec(&topic, 4)).expect("a subscriber");
    send(&publisher, 1, 1).expect("a send");
    drop(first);
    publisher.housekeep();
    advance(&clock, 5 * SECOND);
    let back = transport.subscribe(&spec(&topic, 4)).expect("it comes back");
    send(&publisher, 1, 2).expect("a send that admits it");
    advance(&clock, SECOND);
    drop(back);
    publisher.housekeep();
    advance(&clock, 5 * SECOND);
    publisher.housekeep();
    assert_eq!(publisher.ranks(), [0], "11 s after the first leave, 5 s after the last");
    advance(&clock, 5 * SECOND);
    publisher.housekeep();
    assert!(publisher.ranks().is_empty(), "10 s after the last leave");
}

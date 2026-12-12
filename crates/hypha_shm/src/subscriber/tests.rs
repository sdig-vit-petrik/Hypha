//! The tests of `subscriber`.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use hypha_core::port::qos::SubscriberSlots;
use hypha_core::port::{PortError, QosPolicy, QosRequest, TopicSpec};
use hypha_testkit::unique_name;
use hypha_wire::frame::FrameMetadata;

use super::candidate_streams;
use crate::layout::subscriber_entry;
use crate::registry::{Access, Registry};
use crate::segment::Segment;
use crate::test_log::{install, logged};
use crate::transport::Transport;
use crate::waitset::Trigger;

/// The entry of the first stream `subscriber` reads.
fn first_entry(subscriber: &super::Subscriber) -> std::sync::Arc<super::StreamEntry> {
    std::sync::Arc::clone(&crate::locked(&subscriber.streams).readers[0].entry)
}

/// How many ports of the first stream could not be opened.
fn unread_count(subscriber: &super::Subscriber) -> usize {
    crate::locked(&crate::locked(&subscriber.streams).readers[0].ports).unread.len()
}

thread_local! {
    static MATCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

/// A wildcard subscriber matched its pattern against the domain's streams (on this thread).
pub(super) fn count_match() {
    MATCHES.with(|count| count.set(count.get().saturating_add(1)));
}

fn declared() -> QosRequest {
    QosRequest::Declared(QosPolicy::new("subscriber_unit", 2, 2, 2))
}

/// A wake-up address is written into the entry its subscriber still holds, and into no
/// entry another subscriber took over in the meantime.
#[test]
fn a_waitset_leaves_an_entry_that_was_taken_over_alone() {
    let transport = Transport::with_name(&unique_name("takeover")).expect("transport");
    let topic = format!("/{}", unique_name("takeover"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let entry = &first_entry(&subscriber);
    let waker = |entry: &super::StreamEntry| {
        let words = entry.control.subscriber_words(entry.index).expect("words");
        words[subscriber_entry::WAKER].load(Ordering::Acquire)
    };

    let mut waitset = transport.waitset("takeover").expect("waitset");
    let attached = waitset.attach(subscriber.open_listeners().expect("listeners"), Trigger::Event);
    assert!(attached.is_ok());
    assert_ne!(waker(entry), 0, "the entry holds its WaitSet's address");

    let registry = Registry::lock(entry.session.directory(), Access::Write).expect("lock");
    entry.control.remove_subscriber(&registry, entry.index);
    let (index, generation) = entry
        .control
        .add_subscriber(&registry, 99, 99, 1, SubscriberSlots::Unsplit, &topic)
        .expect("another subscriber takes the slot");
    drop(registry);
    assert_eq!(index, entry.index);
    assert_ne!(generation, entry.generation);

    let mut second = transport.waitset("takeover").expect("waitset");
    second.attach(subscriber.open_listeners().expect("listeners"), Trigger::Event).expect("attach");
    assert_eq!(waker(entry), 0, "the new holder's entry was not written");
    drop((waitset, second));
    assert_eq!(waker(entry), 0, "nor cleared by a WaitSet that never owned it");
}

/// While another process holds the registry lock, the endpoints that cannot take it give
/// up after the lock timeout: a subscriber and a publisher leave their table entries to
/// `hypha clean` and say so, and a `WaitSet` is refused with the lock's error code.
#[test]
fn endpoints_give_up_on_a_registry_lock_that_stays_held() {
    install();
    let transport = Transport::with_name(&unique_name("lock_held")).expect("transport");
    let topic = format!("/{}", unique_name("lock_held"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let publisher = transport.publish(&spec).expect("publisher");
    let directory = first_entry(&subscriber).session.directory().to_path_buf();
    let entry_index = first_entry(&subscriber).index;
    let control = std::sync::Arc::clone(&first_entry(&subscriber).control);

    let registry = Registry::lock(&directory, Access::Write).expect("lock");
    let refused = std::thread::scope(|scope| {
        let dropped_subscriber = scope.spawn(|| drop(subscriber));
        let dropped_publisher = scope.spawn(|| drop(publisher));
        let refused = transport.waitset("lock_held").err();
        dropped_subscriber.join().expect("the subscriber drops");
        dropped_publisher.join().expect("the publisher drops");
        refused
    });
    assert_eq!(refused, Some(PortError::Backend(crate::registry::BACKEND_LOCK_TIMEOUT)));
    assert!(control.subscriber(entry_index).is_some(), "the entry stays for `hypha clean`");
    let lines = [
        format!("the subscriber entry of topic '{topic}' stays until `hypha clean`"),
        format!("the ports of topic '{topic}' stay until `hypha clean`"),
    ];
    for line in lines {
        assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
    }
    drop(registry);
}

/// A ring that names a slot outside the pool loses that entry with a line; the entries
/// after it are still read.
#[test]
fn a_ring_entry_outside_the_pool_is_skipped_and_the_next_is_read() {
    install();
    let transport = Transport::with_name(&unique_name("bad_slot")).expect("transport");
    let topic = format!("/{}", unique_name("bad_slot"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let publisher = transport.publish(&spec).expect("publisher");
    let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
    let metadata = FrameMetadata {
        schema_hash: 1,
        publisher_id: 1,
        sequence: 0,
        transport_sent_nanos: now,
        framework_sent_nanos: now,
    };
    let send = |byte: u8| {
        let mut loan = publisher.loan(1).expect("loan");
        loan.as_mut_bytes()[0] = byte;
        loan.send_frame(metadata, 0).expect("send");
    };
    send(1);
    let first = subscriber.try_receive().expect("receive").expect("the first sample");
    assert_eq!(first.payload(), [1]);
    drop(first);

    let entry = &first_entry(&subscriber);
    let port = entry.control.publishers().next().expect("the publisher's port").port;
    let (segment, _payload) = Segment::open(
        entry.control.directory(),
        port,
        entry.control.subscriber_slots(),
        entry.control.max_depth(),
        entry.index,
    )
    .expect("open")
    .expect("present");
    let ring = segment.ring(entry.index).expect("the subscriber's ring");
    let outside = u64::try_from(segment.shape().slots).expect("slots");
    ring.push(2, outside, |_| {});
    send(2);

    let second = subscriber.try_receive().expect("receive").expect("the next sample");
    assert_eq!(second.payload(), [2]);
    let line = format!("topic '{topic}': a ring named a slot outside its pool");
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
}

/// A port whose segment cannot be opened at one receive is opened again at a later one,
/// with no change of the publisher table in between, and its samples are then read (#743).
#[test]
fn a_port_that_could_not_be_opened_is_opened_again_and_read() {
    install();
    let transport = Transport::with_name(&unique_name("reopen")).expect("transport");
    let topic = format!("/{}", unique_name("reopen"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let publisher = transport.publish(&spec).expect("publisher");
    let entry = &first_entry(&subscriber);
    let port = entry.control.publishers().next().expect("the publisher's port").port;
    let path = crate::segment::segment_path(entry.control.directory(), port);
    let aside = path.with_extension("aside");

    // A directory in the segment's place: the open fails, as it would for want of a
    // descriptor. The publisher keeps its mapping and sends into the same file.
    std::fs::rename(&path, &aside).expect("move the segment aside");
    std::fs::create_dir(&path).expect("a directory in its place");
    let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
    let metadata = FrameMetadata {
        schema_hash: 1,
        publisher_id: 1,
        sequence: 0,
        transport_sent_nanos: now,
        framework_sent_nanos: now,
    };
    let mut loan = publisher.loan(1).expect("loan");
    loan.as_mut_bytes()[0] = 7;
    loan.send_frame(metadata, 0).expect("send");
    assert!(subscriber.try_receive().expect("receive").is_none(), "the port is not read");
    let line = format!("topic '{topic}': publisher port {port} cannot be read now");
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
    assert!(subscriber.try_receive().expect("receive").is_none(), "nor at the next try");

    std::fs::remove_dir(&path).expect("remove the directory");
    std::fs::rename(&aside, &path).expect("put the segment back");
    // The second failure doubled the interval: the port is due at the second receive.
    assert!(subscriber.try_receive().expect("receive").is_none(), "not due yet");
    let sample = subscriber.try_receive().expect("receive").expect("the waiting sample");
    assert_eq!(sample.payload(), [7]);
    let line = format!("topic '{topic}': publisher port {port} is read again");
    assert!(logged(log::Level::Info, &line), "no line holds '{line}'");
}

/// A publisher's pool that the system will not map fails the receive with a resource
/// limit, in place of a skipped port; the next receive maps it once it can.
#[test]
fn a_pool_that_cannot_be_mapped_fails_the_receive_until_it_can() {
    use std::os::unix::fs::FileExt as _;

    install();
    let transport = Transport::with_name(&unique_name("no_map")).expect("transport");
    let topic = format!("/{}", unique_name("no_map"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(declared());
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let _publisher = transport.publish(&spec).expect("publisher");
    let ctl = &first_entry(&subscriber).control;
    let port = ctl.publishers().next().expect("the publisher's port").port;
    let path = crate::segment::segment_path(ctl.directory(), port);
    let file = std::fs::OpenOptions::new().read(true).write(true).open(&path).expect("open");
    let at = u64::try_from(crate::layout::segment::SLOT_SIZE * crate::layout::WORD).expect("at");
    let mut word = [0_u8; 8];
    file.read_exact_at(&mut word, at).expect("the slot size");
    let (slots, size) = {
        let open = Segment::open(
            ctl.directory(),
            port,
            ctl.subscriber_slots(),
            ctl.max_depth(),
            first_entry(&subscriber).index,
        );
        (open.expect("open").expect("present").0.shape().slots, u64::from_le_bytes(word))
    };
    let length = file.metadata().expect("metadata").len();
    // 2^48 bytes of payload do not fit the address space.
    let huge = (1_u64 << 48) / u64::try_from(slots).expect("slots");
    file.write_all_at(&huge.to_le_bytes(), at).expect("patch");
    file.set_len(length + (1_u64 << 48)).expect("a sparse file");

    assert_eq!(subscriber.try_receive().err(), Some(PortError::ResourceLimit));
    assert_eq!(subscriber.try_receive().err(), Some(PortError::ResourceLimit), "again");
    let refused = format!("topic '{topic}': the system refuses to map the pool");
    let lines = crate::test_log::logged_count(log::Level::Error, &refused);
    assert_eq!(lines, 1, "one line for the two failed receives");
    file.write_all_at(&size.to_le_bytes(), at).expect("restore");
    file.set_len(length).expect("restore the length");
    assert!(subscriber.try_receive().expect("the pool maps now").is_none());
}

/// The streams a pattern can match are those of the streams directory: none before there
/// is one, an error when it cannot be listed.
#[test]
fn a_pattern_finds_no_streams_without_a_directory_and_fails_on_an_unlistable_one() {
    let directory: PathBuf =
        std::env::temp_dir().join(format!("hypha_shm_candidates_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create");
    let spec = TopicSpec::new("/camera/*").with_type("hypha_test/Data");
    assert_eq!(candidate_streams(&directory, &spec), Ok(Vec::new()));
    std::fs::write(directory.join("streams"), b"a file").expect("write");
    assert_eq!(candidate_streams(&directory, &spec), Err(PortError::Backend(0)));
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A reader at its borrow limit on a port that a growth retired, with a frame still queued
/// there, takes no frame of the publisher's new port: it is told of the limit, and once it
/// lets a sample go it reads the queued frame, then the new port's (#743).
#[test]
fn a_reader_at_its_borrow_limit_on_a_retired_port_does_not_read_its_successor() {
    let transport = Transport::with_name(&unique_name("limit_grow")).expect("transport");
    let topic = format!("/{}", unique_name("limit_grow"));
    let spec = crate::fault_tests::spec(&topic, 4);
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let publisher = transport.publish(&spec).expect("publisher");
    let send = |first: u8, len: usize| {
        let now = u64::try_from(hypha_time::steady_now().nanos()).expect("a steady time");
        let metadata = FrameMetadata {
            schema_hash: 1,
            publisher_id: 1,
            sequence: u64::from(first),
            transport_sent_nanos: now,
            framework_sent_nanos: now,
        };
        let mut loan = publisher.loan(len).expect("loan");
        loan.as_mut_bytes()[0] = first;
        loan.send_frame(metadata, 0).expect("send");
    };
    for first in 1..=3 {
        send(first, 1);
    }
    let held: Vec<_> = (0..2)
        .map(|_| subscriber.try_receive().expect("receive").expect("a queued sample"))
        .collect();
    send(4, 6_000);
    assert_eq!(
        subscriber.try_receive().map(|sample| sample.map(|sample| sample.payload()[0])),
        Err(PortError::BorrowLimit),
        "frame 3 waits on the retired port, and frame 4 waits behind it"
    );
    drop(held);
    let read: Vec<u8> = std::iter::from_fn(|| subscriber.try_receive().expect("receive"))
        .map(|sample| sample.payload()[0])
        .collect();
    assert_eq!(read, [3, 4]);
}

/// A port that first fails transiently (`Backend(0)`) and then becomes `BACKEND_CORRUPTED`
/// updates its existing unread record in place instead of pushing duplicates on every
/// receive or permanently holding back a later grown port of the same publisher (#765).
#[test]
fn a_transient_unread_port_that_turns_corrupt_stops_blocking_and_does_not_grow_unread() {
    use std::os::unix::fs::FileExt as _;

    let transport = Transport::with_name(&unique_name("unread_corrupt")).expect("transport");
    let topic = format!("/{}", unique_name("unread_corrupt"));
    let policy = QosPolicy::new("unread_corrupt", 4, 4, 4);
    let spec = TopicSpec::new(&topic)
        .with_type("hypha_test/Data")
        .with_qos(QosRequest::Declared(policy))
        .with_payload_capacity(hypha_core::port::PayloadCapacity::Growable)
        .with_initial_payload(64)
        .keeping(4);
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let publisher = transport.publish(&spec).expect("publisher");
    let ctl_dir = first_entry(&subscriber).control.directory().to_path_buf();
    let p1_id = publisher.port_id();
    let p1 = crate::segment::segment_path(&ctl_dir, p1_id);
    // Queue one sample on port 1 so it stays in the table after growth, then grow to port 2.
    crate::fault_tests::send(&publisher, 1, 1).expect("send p1");
    let mut big = publisher.loan(256).expect("grow to p2");
    big.as_mut_bytes().fill(2);
    let now = u64::try_from(hypha_time::steady_now().nanos()).expect("steady");
    big.send_frame(
        hypha_wire::frame::FrameMetadata {
            schema_hash: 1,
            publisher_id: 2,
            sequence: 2,
            transport_sent_nanos: now,
            framework_sent_nanos: now,
        },
        0,
    )
    .expect("send p2");
    let aside = p1.with_extension("aside");

    std::fs::rename(&p1, &aside).expect("move aside");
    std::fs::create_dir(&p1).expect("dir in place");
    assert!(subscriber.try_receive().expect("recv 1").is_none(), "retired p1 holds back grown p2");

    std::fs::remove_dir(&p1).expect("rm dir");
    std::fs::rename(&aside, &p1).expect("restore");
    std::fs::OpenOptions::new()
        .write(true)
        .open(&p1)
        .expect("open")
        .write_all_at(&0_u64.to_le_bytes(), 0)
        .expect("corrupt magic");

    let sample = subscriber.try_receive().expect("recv 2").expect("p2 unblocked");
    assert_eq!(sample.header().metadata.publisher_id, 2);
    for _ in 0..10 {
        assert!(subscriber.try_receive().expect("idle recv").is_none());
    }
    let unread_len = unread_count(&subscriber);
    assert_eq!(unread_len, 1, "no duplicate unread entries pushed on repeated receives");
}

/// A wildcard follows streams created after it, and matches its pattern again only when the
/// registry's listing epoch moved: the count of matches does not grow over idle receives.
#[test]
fn a_wildcard_matches_again_only_when_the_epoch_moves() {
    let transport = Transport::with_name(&unique_name("follow")).expect("transport");
    let prefix = format!("/{}", unique_name("follow"));
    let pattern = format!("{prefix}/*");
    let wildcard = TopicSpec::new(&pattern).with_type("hypha_test/Data").keeping(2);
    let subscriber = transport.subscribe(&wildcard).expect("wildcard");
    let matches = || MATCHES.with(std::cell::Cell::get);
    // Our own creation moved the epoch: one match, which finds nothing and changes nothing.
    assert!(subscriber.try_receive().expect("receive").is_none());
    let settled = matches();
    for _ in 0..100 {
        assert!(subscriber.try_receive().expect("receive").is_none());
    }
    assert_eq!(matches(), settled, "no match while the epoch stands still");

    // A stream that does not match moves the epoch, and is matched against, and not joined.
    let other = TopicSpec::new(&format!("/{}/other", unique_name("elsewhere")))
        .with_type("hypha_test/Data");
    let _other = transport.publish(&other).expect("publisher");
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert!(matches() > settled, "the epoch moved");
    assert_eq!(subscriber.topics_buffer_size(), 0, "nothing joined");

    // A matching stream is joined; the joining moves the epoch once more, then it settles.
    let topic = TopicSpec::new(&format!("{prefix}/late")).with_type("hypha_test/Data");
    let _late = transport.publish(&topic).expect("publisher");
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert_eq!(subscriber.topics_buffer_size(), 2, "the later topic is joined");
    assert!(subscriber.try_receive().expect("receive").is_none());
    let settled = matches();
    for _ in 0..100 {
        assert!(subscriber.try_receive().expect("receive").is_none());
    }
    assert_eq!(matches(), settled, "no match while the epoch stands still");
}

/// A later stream that refuses the wildcard (its subscriber slots are full) is logged once and
/// skipped; the registry changes that follow do not try it again.
#[test]
fn a_wildcard_logs_a_later_stream_it_cannot_join_once() {
    install();
    let transport = Transport::with_name(&unique_name("follow_full")).expect("transport");
    let prefix = format!("/{}", unique_name("follow_full"));
    let pattern = format!("{prefix}/*");
    let subscriber = transport
        .subscribe(&TopicSpec::new(&pattern).with_type("hypha_test/Data").keeping(2))
        .expect("wildcard");
    let topic = format!("{prefix}/full");
    let policy = QosRequest::Declared(crate::qos::default_policy());
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").with_qos(policy);
    let _publisher = transport.publish(&spec).expect("publisher");
    // The declared subscribers fill their policy, and the observers their reserved slots.
    let observer = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let mut held: Vec<_> = (0..crate::qos::DEFAULT_MAX_SUBSCRIBERS)
        .map(|_| transport.subscribe(&spec).expect("declared subscriber"))
        .collect();
    held.extend(
        (0..crate::qos::RESERVED_OBSERVER_SUBSCRIBERS)
            .map(|_| transport.subscribe(&observer).expect("observer")),
    );
    let line = format!("topic '{topic}' matches '{pattern}' but cannot be joined");
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert_eq!(subscriber.topics_buffer_size(), 0, "the full stream is skipped");
    assert_eq!(crate::test_log::logged_count(log::Level::Warn, &line), 1);
    // Later changes of the registry match again, and do not try the stream or log it again.
    let _other =
        transport.publish(&TopicSpec::new(&format!("{prefix}/two")).with_type("hypha_test/Data"));
    for _ in 0..3 {
        assert!(subscriber.try_receive().expect("receive").is_none());
    }
    assert_eq!(subscriber.topics_buffer_size(), 2, "the next stream is joined");
    assert_eq!(crate::test_log::logged_count(log::Level::Warn, &line), 1);
    drop(held);
}

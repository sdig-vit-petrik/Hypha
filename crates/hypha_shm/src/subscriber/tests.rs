//! The tests of `subscriber`.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use hypha_core::port::{PortError, TopicSpec};
use hypha_testkit::unique_name;
use hypha_wire::frame::FrameMetadata;

use super::streams_of;
use crate::layout::subscriber_entry;
use crate::registry::{Access, Registry};
use crate::test_log::{install, logged};
use crate::transport::Transport;
use crate::waitset::Trigger;

/// The entry of the first stream `subscriber` reads.
fn first_entry(subscriber: &super::Subscriber) -> std::sync::Arc<super::StreamEntry> {
    std::sync::Arc::clone(&subscriber.readers[0].entry)
}

/// A wake-up address is written into the entry its subscriber still holds, and into no
/// entry another subscriber took over in the meantime.
#[test]
fn a_waitset_leaves_an_entry_that_was_taken_over_alone() {
    let transport = Transport::with_name(&unique_name("takeover")).expect("transport");
    let topic = format!("/{}", unique_name("takeover"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").keeping(2);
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
        .add_subscriber(&registry, 99, 99, 1, &topic)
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
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").keeping(2);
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
        format!("the port of topic '{topic}' stays until `hypha clean`"),
    ];
    for line in lines {
        assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
    }
    drop(registry);
}

/// Send one byte, `byte`, on `publisher`.
fn send_byte(publisher: &crate::Publisher, byte: u8) {
    let metadata = FrameMetadata {
        schema_hash: 1,
        publisher_id: 1,
        sequence: u64::from(byte),
        // Later than any subscriber of these tests: never history.
        transport_sent_nanos: 1 << 62,
        framework_sent_nanos: 1 << 62,
    };
    let mut loan = publisher.loan(1).expect("loan");
    loan.as_mut_bytes()[0] = byte;
    loan.send_frame(metadata, 0).expect("send");
}

/// A ring entry that names a chunk its publisher does not hold, or an index outside its
/// chunk, was written by a faulty peer (SHM-R5): it is skipped with one line per receive,
/// and the entries after it are still read.
#[test]
fn a_ring_entry_of_no_chunk_is_skipped_and_the_next_is_read() {
    install();
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
    let transport = crate::fault_tests::clocked(&unique_name("bad_entry"), &clock);
    let topic = format!("/{}", unique_name("bad_entry"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").keeping(4);
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let publisher = transport.publish(&spec).expect("publisher");
    send_byte(&publisher, 1);
    let first = subscriber.try_receive().expect("receive").expect("the first sample");
    assert_eq!(first.payload(), [1]);
    drop(first);

    let index = first_entry(&subscriber).index;
    let base = publisher.chunks()[0];
    for bad in [crate::layout::entry(999, 0), crate::layout::entry(base.serial, base.slots)] {
        publisher.with_ring(index, |ring| ring.push(4, bad, |_| {})).expect("the ring");
    }
    send_byte(&publisher, 2);
    let second = subscriber.try_receive().expect("receive").expect("the next sample");
    assert_eq!(second.payload(), [2]);
    let line = format!(
        "topic '{topic}': a ring named a chunk or a slot its publisher does not hold (2 entries)"
    );
    assert!(logged(log::Level::Warn, &line), "no line holds '{line}'");
}

/// A slot chunk the system refuses to map (no memory, `RLIMIT_MEMLOCK`) is not popped: the
/// receive fails with a resource limit, and the mapping is tried again after a second of
/// steady time, not at each receive. One error line, one info line once it maps; the
/// entries the ring evicted meanwhile are the subscriber's missing sequences.
#[test]
fn a_chunk_that_cannot_be_mapped_fails_the_receive_and_is_tried_each_second() {
    install();
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
    let transport = crate::fault_tests::clocked(&unique_name("no_map"), &clock);
    let topic = format!("/{}", unique_name("no_map"));
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data").keeping(2);
    let subscriber = transport.subscribe(&spec).expect("subscriber");
    let publisher = transport.publish(&spec).expect("publisher");
    send_byte(&publisher, 1);
    crate::chunk::refuse_views(u32::MAX);
    assert_eq!(subscriber.try_receive().err(), Some(PortError::ResourceLimit));
    let tried = u32::MAX - crate::chunk::refused_views_left();
    assert_eq!(tried, 1, "one try");
    for byte in 2..=5 {
        send_byte(&publisher, byte);
        assert_eq!(subscriber.try_receive().err(), Some(PortError::ResourceLimit), "{byte}");
    }
    assert_eq!(u32::MAX - crate::chunk::refused_views_left(), 1, "no try within the second");
    clock.fetch_add(1_000_000_000, Ordering::AcqRel);
    assert_eq!(subscriber.try_receive().err(), Some(PortError::ResourceLimit));
    assert_eq!(u32::MAX - crate::chunk::refused_views_left(), 2, "a try after the second");
    crate::chunk::refuse_views(0);
    clock.fetch_add(1_000_000_000, Ordering::AcqRel);
    let read: Vec<u8> = std::iter::from_fn(|| subscriber.try_receive().expect("receive"))
        .map(|sample| sample.payload()[0])
        .collect();
    assert_eq!(read, [4, 5], "the queue of 2 kept the newest; 1 to 3 were evicted, counted");
    let refused = format!("topic '{topic}': the system refuses to open or map a slot chunk");
    assert_eq!(crate::test_log::logged_count(log::Level::Error, &refused), 1, "one line");
    let again = format!("topic '{topic}': the chunks of publisher port");
    assert!(logged(log::Level::Info, &again), "no line holds '{again}'");
}

/// The streams of a topic are those of the streams directory: none before there is one, an
/// error when it cannot be listed.
#[test]
fn a_topic_has_no_streams_without_a_directory_and_fails_on_an_unlistable_one() {
    let directory: PathBuf =
        std::env::temp_dir().join(format!("hypha_shm_candidates_{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&directory);
    std::fs::create_dir_all(&directory).expect("create");
    assert_eq!(streams_of(&directory, "/camera"), Ok(Vec::new()));
    std::fs::write(directory.join("streams"), b"a file").expect("write");
    assert_eq!(streams_of(&directory, "/camera"), Err(PortError::Backend(0)));
    std::fs::remove_dir_all(directory).expect("remove");
}

/// A stream whose chunk cannot be mapped fails its own receives alone: a reader of every schema
/// gets the frames of the other streams meanwhile.
#[test]
fn a_stream_that_cannot_be_mapped_keeps_no_other_stream_waiting() {
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
    let transport = crate::fault_tests::clocked(&unique_name("starve"), &clock);
    let topic = format!("/{}", unique_name("starve"));
    let spec = |digit: &str| {
        TopicSpec::new(&topic).with_type("hypha_test/Data").with_md5(&digit.repeat(32)).keeping(2)
    };
    let first = transport.publish(&spec("1")).expect("publisher");
    let second = transport.publish(&spec("2")).expect("publisher");
    let every = TopicSpec::new(&topic).keeping(2).reading_every_schema();
    let subscriber = transport.subscribe(&every).expect("a reader of every schema");
    send_byte(&first, 1);
    send_byte(&second, 2);
    crate::chunk::refuse_views(1);
    let received = (0..4).filter_map(|_| subscriber.try_receive().ok().flatten()).count();
    assert_eq!(received, 1, "the stream that can be mapped gives its frame");
}

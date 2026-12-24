//! The tests of `subscriber`.

use std::path::PathBuf;
use std::sync::atomic::Ordering;

use hypha_core::port::{PortError, TopicSpec};
use hypha_testkit::unique_name;
use hypha_wire::frame::FrameMetadata;

use super::candidate_streams;
use crate::layout::subscriber_entry;
use crate::registry::{Access, Registry};
use crate::test_log::{install, logged, logged_count};
use crate::transport::Transport;
use crate::waitset::Trigger;

/// The entry of the first stream `subscriber` reads.
fn first_entry(subscriber: &super::Subscriber) -> std::sync::Arc<super::StreamEntry> {
    std::sync::Arc::clone(&crate::locked(&subscriber.streams).readers[0].entry)
}

thread_local! {
    static MATCHES: std::cell::Cell<u64> = const { std::cell::Cell::new(0) };
}

thread_local! {
    /// Run once on this thread after a wildcard listed its streams and before it locks the
    /// registry to join them.
    static BEFORE_JOIN_LOCK: std::cell::RefCell<Option<Box<dyn FnOnce()>>> =
        const { std::cell::RefCell::new(None) };
}

/// Run the hook of [`BEFORE_JOIN_LOCK`], once.
pub(super) fn before_join_lock() {
    if let Some(run) = BEFORE_JOIN_LOCK.with_borrow_mut(Option::take) {
        run();
    }
}

/// A wildcard subscriber matched its pattern against the domain's streams (on this thread).
pub(super) fn count_match() {
    MATCHES.with(|count| count.set(count.get().saturating_add(1)));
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
    let spec = TopicSpec::new(&topic).with_type("hypha_test/Data");
    let _publisher = transport.publish(&spec).expect("publisher");
    // The subscribers fill every slot of the stream.
    let held: Vec<_> = (0..crate::qos::MAX_SUBSCRIBERS)
        .map(|_| transport.subscribe(&spec).expect("subscriber"))
        .collect();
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

/// #870: a stream removed while a wildcard subscriber waited for the registry lock to join it
/// is not marked tried: made again later, it is joined and its frames are read.
#[test]
fn a_wildcard_joins_a_stream_made_again_after_it_was_removed_under_the_join() {
    let transport = Transport::with_name(&unique_name("rejoin")).expect("transport");
    let prefix = format!("/{}", unique_name("rejoin"));
    let wildcard = TopicSpec::new(&format!("{prefix}/*")).with_type("hypha_test/Data").keeping(2);
    let subscriber = transport.subscribe(&wildcard).expect("wildcard");
    let topic = TopicSpec::new(&format!("{prefix}/a")).with_type("hypha_test/Data");
    let first = transport.publish(&topic).expect("a publisher");
    BEFORE_JOIN_LOCK.with_borrow_mut(|hook| *hook = Some(Box::new(move || drop(first))));
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert_eq!(subscriber.topics_buffer_size(), 0, "the stream went under the join");
    let again = transport.publish(&topic).expect("the publisher again");
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert_eq!(subscriber.topics_buffer_size(), 2, "the stream made again is joined");
    send_byte(&again, 7);
    let sample = subscriber.try_receive().expect("receive").expect("its frame");
    assert_eq!(sample.payload(), [7]);
}

/// #870: a wildcard whose steady source fails at a join leaves the epoch unseen, so the next
/// poll joins the stream with no further change of the registry.
#[test]
fn a_wildcard_whose_clock_fails_joins_at_the_next_poll() {
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1_000_000_000));
    let transport = crate::fault_tests::clocked(&unique_name("rejoin_clock"), &clock);
    let prefix = format!("/{}", unique_name("rejoin_clock"));
    let wildcard = TopicSpec::new(&format!("{prefix}/*")).with_type("hypha_test/Data").keeping(2);
    let subscriber = transport.subscribe(&wildcard).expect("wildcard");
    let _publisher = transport
        .publish(&TopicSpec::new(&format!("{prefix}/a")).with_type("hypha_test/Data"))
        .expect("a publisher");
    clock.store(u64::MAX, Ordering::Release);
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert_eq!(subscriber.topics_buffer_size(), 0, "no join without a steady time");
    clock.store(2_000_000_000, Ordering::Release);
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert_eq!(subscriber.topics_buffer_size(), 2, "joined at the next poll");
}

/// A wildcard whose listing of the streams failed marks the epoch seen: it lists again when
/// the registry changes, not at every poll. The failure is logged once, not at each change.
#[test]
fn a_failed_listing_is_tried_again_at_the_next_change_alone() {
    install();
    let transport = Transport::with_name(&unique_name("unlisted")).expect("transport");
    let prefix = format!("/{}", unique_name("unlisted"));
    let wildcard = TopicSpec::new(&format!("{prefix}/*")).with_type("hypha_test/Data").keeping(2);
    let subscriber = transport.subscribe(&wildcard).expect("wildcard");
    assert!(subscriber.try_receive().expect("receive").is_none());
    let directory = crate::domain::directory().expect("the domain").to_path_buf();
    let (streams, aside) = (directory.join("streams"), directory.join("streams.aside"));
    std::fs::rename(&streams, &aside).expect("the streams set aside");
    crate::fault_tests::write_private(&streams, b"not a directory");
    drop(Registry::lock(&directory, Access::Write).expect("a change moves the epoch"));
    let matches = || MATCHES.with(std::cell::Cell::get);
    let before = matches();
    for _ in 0..10 {
        assert!(subscriber.try_receive().expect("receive").is_none());
    }
    let warning = format!("the streams of '{prefix}/*' cannot be listed");
    assert_eq!(logged_count(log::Level::Warn, &warning), 1, "the failure is named");
    drop(Registry::lock(&directory, Access::Write).expect("a second change"));
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert_eq!(logged_count(log::Level::Warn, &warning), 1, "and not named again");
    std::fs::remove_file(&streams).expect("the file goes");
    std::fs::rename(&aside, &streams).expect("the streams back");
    assert_eq!(matches(), before + 2, "one listing, which failed, for each change");
}

/// A stream whose chunk cannot be mapped fails its own receives alone: a set of streams gives
/// the frames of the others meanwhile.
#[test]
fn a_stream_that_cannot_be_mapped_keeps_no_other_stream_of_a_wildcard_waiting() {
    let clock = std::sync::Arc::new(std::sync::atomic::AtomicU64::new(1));
    let transport = crate::fault_tests::clocked(&unique_name("starve"), &clock);
    let prefix = format!("/{}", unique_name("starve"));
    let spec = |name: &str| {
        TopicSpec::new(&format!("{prefix}/{name}")).with_type("hypha_test/Data").keeping(2)
    };
    let first = transport.publish(&spec("a")).expect("publisher");
    let second = transport.publish(&spec("b")).expect("publisher");
    let subscriber = transport.subscribe(&spec("*")).expect("wildcard");
    send_byte(&first, 1);
    send_byte(&second, 2);
    crate::chunk::refuse_views(1);
    let received = (0..4).filter_map(|_| subscriber.try_receive().ok().flatten()).count();
    assert_eq!(received, 1, "the stream that can be mapped gives its frame");
}

/// §5.3: a registry writer that died mid-change leaves the listing epoch odd until the next
/// writer. A wildcard joins the streams made before that death all the same.
#[test]
fn a_wildcard_joins_a_later_stream_after_a_registry_writer_died() {
    let transport = Transport::with_name(&unique_name("odd")).expect("transport");
    let prefix = format!("/{}", unique_name("odd"));
    let wildcard = TopicSpec::new(&format!("{prefix}/*")).with_type("hypha_test/Data").keeping(2);
    let subscriber = transport.subscribe(&wildcard).expect("wildcard");
    assert!(subscriber.try_receive().expect("receive").is_none());
    let topic = TopicSpec::new(&format!("{prefix}/late")).with_type("hypha_test/Data");
    let _late = transport.publish(&topic).expect("publisher");
    crate::registry::die_mid_change(crate::domain::directory().expect("the domain"));
    assert!(subscriber.try_receive().expect("receive").is_none());
    assert_eq!(subscriber.topics_buffer_size(), 2, "the later topic is joined");
}

//! A loan the publisher refuses, or one given up unsent, takes no sequence number; a refused
//! plain loan drops its message and the subscriber counts it. The plain loan leaves its
//! bytes unwritten and the reserved loan zeroes them.

use std::sync::Arc;

use hypha_node::safe::{self, Error, HyphaLoan, HyphaPublisher, HyphaSubscriber};

use hypha_node::cycle::{Cycle, DriverSetup};
use hypha_node::timeline::{
    CycleClock, HostClock, HostOnly, NodeSetup, TimeMode, Timeline, TimelineSource,
};

use crate::common::{Bus, receive, send};

/// The payload bound of the test publisher. A loan over it is refused as `TooLarge`.
const BOUND: usize = 64;

/// A publisher with the default two loans, and a subscriber of its topic.
struct Topic {
    _bus: Bus,
    publisher: HyphaPublisher,
    subscriber: Arc<HyphaSubscriber>,
}

impl Topic {
    fn new() -> Self {
        let bus = Bus::new("loans");
        let topic = format!("/{}", hypha_testkit::unique_name("loans"));
        let publisher = bus.publisher(&topic, BOUND, 0);
        let subscriber = bus.subscriber(&topic, 4);
        Self { _bus: bus, publisher, subscriber }
    }

    /// A loan of `size` bytes, by the reservation or by the plain loan.
    fn hold(&self, size: usize, reserve: bool) -> Result<HyphaLoan, Error> {
        if reserve {
            safe::publisher_reserve_frame(&self.publisher, size)
        } else {
            safe::publisher_loan_frame(&self.publisher, size)
        }
    }

    /// Send one frame and read it: whether it arrived.
    fn round_trip(&self, bytes: &[u8]) -> bool {
        send(&self.publisher, bytes);
        self.receive()
    }

    fn receive(&self) -> bool {
        safe::subscriber_receive(&self.subscriber).expect("a receive").is_some()
    }

    fn missing(&self) -> u64 {
        self.subscriber.missing_sequences()
    }
}

#[test]
fn a_loan_refused_or_given_up_takes_no_sequence_number() {
    for (case, reserve, size) in
        [("a plain loan too large", false, BOUND + 1), ("a reservation too large", true, BOUND + 1)]
    {
        let topic = Topic::new();
        assert!(topic.round_trip(b"one!"));
        assert_eq!(topic.hold(size, reserve).err(), Some(Error::TooLarge), "{case}");
        assert!(topic.round_trip(b"two!"), "{case}: the frame after the refusal arrives");
        assert_eq!(topic.missing(), 0, "{case}: no gap");
    }
    let topic = Topic::new();
    assert!(topic.round_trip(b"one!"));
    drop(topic.hold(8, false).expect("a loan"));
    assert!(topic.round_trip(b"two!"));
    assert_eq!(topic.missing(), 0, "a loan given up unsent takes no number");
}

/// A third loan of a publisher that holds two is `LoanLimit`, not `PoolExhausted`: the pool
/// has room. A reservation may ask again and loses nothing; the plain loan, whose caller
/// sends at once, drops its message, and the subscriber counts it.
#[test]
fn a_loan_past_the_loan_count_is_loan_limit_and_only_the_plain_loan_counts_a_lost_frame() {
    let topic = Topic::new();
    assert!(topic.round_trip(b"one!"));
    for (reserve, missing) in [(true, 0), (false, 1)] {
        let held =
            [topic.hold(4, reserve), topic.hold(4, reserve)].map(|loan| loan.expect("a loan"));
        assert_eq!(topic.hold(4, reserve).err(), Some(Error::LoanLimit));
        for loan in held {
            safe::loan_send(loan, -1).expect("a send");
            assert!(topic.receive());
        }
        assert_eq!(topic.missing(), missing, "reserve {reserve}");
    }
}

/// Every slot of the pool is sent dirty. The plain loan then shows the old bytes, so the
/// encode path pays no zero fill; the reserved loan, which an application writes in part,
/// is zeros.
#[test]
fn the_plain_loan_leaves_the_bytes_unwritten_and_the_reserved_loan_is_zeroed() {
    let topic = Topic::new();
    for _ in 0..4096 {
        assert!(topic.round_trip(&[0xAB; BOUND]));
    }
    for (reserve, expected) in [(false, 0xAB_u8), (true, 0)] {
        let mut loan = topic.hold(BOUND, reserve).expect("a loan");
        assert_eq!(loan.payload_mut().expect("the bytes"), [expected; BOUND], "reserve {reserve}");
    }
}

/// Multiple threads sending loans on one publisher at the same time assign sequence numbers
/// at commit time inside the transport delivery lock (#743): every frame arrives in strict
/// ascending sequence order with zero reordered drops and zero missing sequences, including
/// across concurrent pool growth.
#[test]
fn concurrent_senders_on_one_publisher_deliver_all_frames_in_strict_sequence_order() {
    use std::sync::Barrier;

    use hypha_node::safe::{
        Declaration, PayloadCapacity, PublisherSettings, QosPolicy, QosRequest, SubscriberIdentity,
        SubscriberSettings,
    };

    const THREADS: usize = 4;
    const PER_THREAD: usize = 64;
    const TOTAL: usize = THREADS * PER_THREAD;
    const TYPE: &str = "std_msgs/Counter";
    const MD5: &str = "d9d213e8c146065ec958333c617eb1a6";

    let name = hypha_testkit::unique_name("concurrent_senders");
    let node = safe::node_create(hypha_replay::source(), &name, None, None).expect("node");
    let topic = format!("/{name}");
    let policy = QosPolicy::new("concurrent_deep", 4, 4, TOTAL);
    let publisher = Arc::new(
        safe::publish_with_qos(
            &node,
            &topic,
            TYPE,
            MD5,
            "",
            PublisherSettings {
                latch: false,
                loaned_samples: u32::try_from(THREADS * 2).expect("u32"),
                declaration: Declaration {
                    request: QosRequest::Declared(policy.clone()),
                    payload: PayloadCapacity::Growable,
                    initial_payload: 64,
                },
            },
        )
        .expect("publisher"),
    );
    let subscriber = safe::subscribe_typed(
        &node,
        &topic,
        &SubscriberIdentity { data_type: TYPE, expected_md5: Some(MD5), definition: "" },
        SubscriberSettings {
            depth: TOTAL,
            no_publisher_warning_after_nanos: 0,
            request: QosRequest::Declared(policy),
        },
    )
    .expect("subscriber");
    let barrier = Arc::new(Barrier::new(THREADS));

    std::thread::scope(|scope| {
        for worker in 0..THREADS {
            let publisher = Arc::clone(&publisher);
            let barrier = Arc::clone(&barrier);
            scope.spawn(move || {
                barrier.wait();
                for step in 0..PER_THREAD {
                    // Trigger live pool growth + rehome under concurrent sends.
                    let size = if step == 16 && worker == 0 { 512 } else { 16 + (step % 32) };
                    let mut loan =
                        safe::publisher_reserve_frame(&publisher, size).expect("reserve loan");
                    let tag = u8::try_from((worker * 31 + step) & 0xFF).unwrap_or(0);
                    loan.payload_mut().expect("payload").fill(tag);
                    safe::loan_send(loan, -1).expect("concurrent send succeeds in order");
                }
            });
        }
    });

    let mut received = 0_usize;
    while let Some(sample) = safe::subscriber_receive(&subscriber).expect("receive") {
        let payload = safe::sample_payload(&sample).expect("payload");
        assert!(!payload.is_empty(), "non-empty verified payload");
        received += 1;
    }
    assert_eq!(
        received, TOTAL,
        "every frame arrived in strict sequence order (none dropped as reordered)"
    );
    assert_eq!(subscriber.missing_sequences(), 0, "no sequence gap");
    drop((subscriber, publisher));
    safe::node_destroy(&node);
}

/// The monotonic reading of [`FixedSource`], in nanoseconds: far ahead of any real reading,
/// because a transport subscriber skips the frames stamped before its own creation.
const FIXED_NANOS: u64 = 9_000_000_000_000_000_000;

/// A host clock that reads one monotonic time, whatever the host says.
struct FixedClock;

impl HostClock for FixedClock {
    fn steady(&self) -> hypha_time::Time {
        hypha_time::Time::from_nanos(i64::try_from(FIXED_NANOS).expect("an i64"))
    }

    fn try_wall(&self) -> Option<hypha_time::Time> {
        Some(self.steady())
    }

    fn instant(&self) -> std::time::Instant {
        std::time::Instant::now()
    }
}

/// A source of host time alone whose host clock is [`FixedClock`].
struct FixedSource;

impl TimelineSource for FixedSource {
    fn mode(&self) -> Result<TimeMode, Error> {
        HostOnly.mode()
    }

    fn open(&self, mode: TimeMode, setup: &NodeSetup<'_>) -> Result<Box<dyn Timeline>, Error> {
        HostOnly.open(mode, setup)
    }

    fn host_clock(&self) -> &dyn HostClock {
        &FixedClock
    }

    fn grid_clock(&self, timer: hypha_core::timer::Timer) -> Result<Box<dyn CycleClock>, Error> {
        HostOnly.grid_clock(timer)
    }

    fn driver_clock(
        &self,
        set: &safe::HyphaWaitSet,
        cycle: &Cycle,
        setup: &DriverSetup,
    ) -> Result<(Box<dyn CycleClock>, std::time::Duration), Error> {
        HostOnly.driver_clock(set, cycle, setup)
    }
}

/// The node reads its host clock from the source it was created with (#647): the clock it
/// reports, and the monotonic stamp its frames carry, are the source's.
#[test]
fn a_node_reads_the_host_clock_of_its_source() {
    let bus = Bus::on_source("fixed_clock", &FixedSource);
    assert_eq!(u64::try_from(bus.node.host_clock().steady().nanos()).expect("a u64"), FIXED_NANOS);
    let (_, publisher, subscriber) = bus.topic(4);
    send(&publisher, b"x");
    let (payload, transport_sent_nanos, _) = receive(&subscriber).expect("the frame");
    assert_eq!(payload, b"x");
    assert_eq!(transport_sent_nanos, FIXED_NANOS);
}

//! A loan the publisher refuses, or one given up unsent, takes no sequence number; a refused
//! plain loan drops its message and the subscriber counts it. The plain loan leaves its
//! bytes unwritten and the reserved loan zeroes them.

use std::sync::Arc;

use hypha_node::safe::{self, Error, HyphaLoan, HyphaPublisher, HyphaSubscriber};

use crate::common::{Bus, send};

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

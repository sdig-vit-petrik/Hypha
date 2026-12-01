//! A loan the publisher refuses takes no sequence number; the plain loan leaves its bytes
//! unwritten and the reserved loan zeroes them.
#![expect(clippy::expect_used, reason = "a failing test stops with its message")]

mod common;
use crate::common::c_text;
use crate::common::unique;

use std::ptr;

use hypha_ffi::*;

/// The payload bound of the test publisher. A loan over it is refused as `TooLarge`.
const BOUND: usize = 64;

struct Fixture {
    node: *mut HyphaNode,
    publisher: *mut HyphaPublisher,
    subscriber: *mut HyphaSubscriber,
}

impl Fixture {
    fn new() -> Self {
        let name = c_text(&unique("node"));
        let mut node = ptr::null_mut();
        assert_eq!(
            unsafe {
                hypha_node_create(
                    name.as_ptr(),
                    name.as_bytes().len(),
                    ptr::null(),
                    0,
                    ptr::null(),
                    &raw mut node,
                )
            },
            HyphaStatus::Ok
        );

        let topic = c_text(&format!("/hypha_ffi/refused_loan/{}", unique("topic")));
        let data_type = c_text("test/Bytes");
        let md5 = c_text("d9d213e8c146065ec958333c617eb1a6");
        let definition = c_text("");
        let publisher_options = HyphaPublisherOptions {
            latch: 0,
            loaned_samples: 0,
            qos: HyphaQos { max_payload_dynamic: BOUND as u64, ..HyphaQos::default() },
        };
        let mut publisher = ptr::null_mut();
        assert_eq!(
            unsafe {
                hypha_publish_with_qos(
                    node,
                    topic.as_ptr(),
                    topic.as_bytes().len(),
                    data_type.as_ptr(),
                    data_type.as_bytes().len(),
                    md5.as_ptr(),
                    md5.as_bytes().len(),
                    definition.as_ptr(),
                    0,
                    &raw const publisher_options,
                    &raw mut publisher,
                )
            },
            HyphaStatus::Ok
        );

        let subscriber_options = HyphaSubscriberOptions {
            depth: 4,
            no_publisher_warning_after_nanos: 0,
            qos: HyphaQos::default(),
        };
        let mut subscriber = ptr::null_mut();
        assert_eq!(
            unsafe {
                hypha_subscribe_typed(
                    node,
                    topic.as_ptr(),
                    topic.as_bytes().len(),
                    std::ptr::null(),
                    0,
                    ptr::null(),
                    0,
                    std::ptr::null(),
                    0,
                    &raw const subscriber_options,
                    &raw mut subscriber,
                )
            },
            HyphaStatus::Ok
        );
        Self { node, publisher, subscriber }
    }

    /// The status of a loan of `size` bytes. A granted loan is sent with `payload`.
    fn send(&self, size: usize, payload: &[u8]) -> HyphaStatus {
        let mut loan = ptr::null_mut();
        let mut bytes = ptr::null_mut();
        let status = unsafe {
            hypha_publisher_loan_frame(self.publisher, size, &raw mut loan, &raw mut bytes)
        };
        if status != HyphaStatus::Ok {
            return status;
        }
        let frame = unsafe { std::slice::from_raw_parts_mut(bytes, size) };
        frame
            .get_mut(..payload.len())
            .expect("the loan holds the payload")
            .copy_from_slice(payload);
        assert_eq!(unsafe { hypha_loan_send(loan, -1) }, HyphaStatus::Ok);
        HyphaStatus::Ok
    }

    fn receive_one(&self) -> bool {
        let received = unsafe { crate::common::receive::receive(self.subscriber) };
        assert!(received.is_ok(), "the receive is refused: {:?}", received.as_ref().err());
        received.ok().flatten().is_some()
    }

    fn missing(&self) -> u64 {
        let mut count = u64::MAX;
        assert_eq!(
            unsafe { hypha_subscriber_missing_sequences(self.subscriber, &raw mut count) },
            HyphaStatus::Ok
        );
        count
    }
}

impl Drop for Fixture {
    fn drop(&mut self) {
        unsafe {
            hypha_subscriber_destroy(self.subscriber);
            hypha_publisher_destroy(self.publisher);
            hypha_node_destroy(self.node);
        }
    }
}

#[test]
fn a_loan_refused_as_too_large_leaves_no_gap_at_the_subscriber() {
    let fixture = Fixture::new();
    assert_eq!(fixture.send(4, b"one!"), HyphaStatus::Ok);
    assert!(fixture.receive_one());
    assert_eq!(fixture.missing(), 0);

    assert_eq!(
        fixture.send(BOUND + 1, b"too large"),
        HyphaStatus::TooLarge,
        "the loan over the bound is refused"
    );

    assert_eq!(fixture.send(4, b"two!"), HyphaStatus::Ok);
    assert!(fixture.receive_one(), "the frame after the refused loan arrives");
    assert_eq!(fixture.missing(), 0, "the refused loan took no sequence number");
}

impl Fixture {
    /// A loan of `size` bytes held by the caller, by `reserve` or by the plain loan.
    fn hold(&self, size: usize, reserve: bool) -> Result<*mut HyphaLoan, HyphaStatus> {
        let mut loan = ptr::null_mut();
        let mut bytes = ptr::null_mut();
        let status = unsafe {
            if reserve {
                hypha_publisher_reserve_frame(self.publisher, size, &raw mut loan, &raw mut bytes)
            } else {
                hypha_publisher_loan_frame(self.publisher, size, &raw mut loan, &raw mut bytes)
            }
        };
        if status == HyphaStatus::Ok { Ok(loan) } else { Err(status) }
    }
}

/// The publisher holds two loans. A third is `LoanLimit`, not `PoolExhausted`: the pool has
/// room. Reserved, it is a question the caller may ask again and no frame is lost; asked
/// for by the plain loan, whose caller sends at once, the message is dropped and counted.
#[test]
fn a_loan_past_the_loan_count_is_loan_limit_and_only_the_plain_loan_counts_a_lost_frame() {
    let fixture = Fixture::new();
    assert_eq!(fixture.send(4, b"one!"), HyphaStatus::Ok);
    assert!(fixture.receive_one());

    let first = fixture.hold(4, true).expect("the first loan");
    let second = fixture.hold(4, true).expect("the second loan");
    assert_eq!(fixture.hold(4, true).err(), Some(HyphaStatus::LoanLimit));
    for held in [first, second] {
        assert_eq!(unsafe { hypha_loan_send(held, -1) }, HyphaStatus::Ok);
        assert!(fixture.receive_one());
    }
    assert_eq!(fixture.missing(), 0, "a refused reservation is not a lost frame");

    let first = fixture.hold(4, false).expect("the first loan");
    let second = fixture.hold(4, false).expect("the second loan");
    assert_eq!(fixture.hold(4, false).err(), Some(HyphaStatus::LoanLimit));
    for held in [first, second] {
        assert_eq!(unsafe { hypha_loan_send(held, -1) }, HyphaStatus::Ok);
        assert!(fixture.receive_one());
    }
    assert_eq!(fixture.missing(), 1, "a refused plain loan drops its message");
}

/// A reservation over the payload bound is `TooLarge` and, like every refused reservation,
/// takes no sequence number.
#[test]
fn a_reservation_refused_as_too_large_leaves_no_gap() {
    let fixture = Fixture::new();
    assert_eq!(fixture.send(4, b"one!"), HyphaStatus::Ok);
    assert!(fixture.receive_one());
    assert_eq!(fixture.hold(BOUND + 1, true).err(), Some(HyphaStatus::TooLarge));
    assert_eq!(fixture.send(4, b"two!"), HyphaStatus::Ok);
    assert!(fixture.receive_one());
    assert_eq!(fixture.missing(), 0, "the refused reservation took no sequence number");
}

/// The bytes of a loan of `size` bytes from the plain loan or from `reserve`, dropped unsent.
fn loan_bytes(fixture: &Fixture, size: usize, reserve: bool) -> Vec<u8> {
    let mut loan = ptr::null_mut();
    let mut bytes = ptr::null_mut();
    let status = unsafe {
        if reserve {
            hypha_publisher_reserve_frame(fixture.publisher, size, &raw mut loan, &raw mut bytes)
        } else {
            hypha_publisher_loan_frame(fixture.publisher, size, &raw mut loan, &raw mut bytes)
        }
    };
    assert_eq!(status, HyphaStatus::Ok);
    let held = unsafe { std::slice::from_raw_parts(bytes, size) }.to_vec();
    unsafe { hypha_loan_drop(loan) };
    held
}

/// Sends dirty every slot of the pool. The plain loan then shows the old bytes: the encode
/// path pays no zero fill. The reserved loan, which an application writes in part, is zeros.
#[test]
fn the_plain_loan_leaves_the_bytes_unwritten_and_the_reserved_loan_is_zeroed() {
    let fixture = Fixture::new();
    for _ in 0..4096 {
        assert_eq!(fixture.send(BOUND, &[0xAB; BOUND]), HyphaStatus::Ok);
        assert!(fixture.receive_one());
    }
    assert_eq!(loan_bytes(&fixture, BOUND, false), [0xAB_u8; BOUND]);
    assert_eq!(loan_bytes(&fixture, BOUND, true), [0_u8; BOUND]);
}

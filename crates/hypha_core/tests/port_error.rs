//! Tests for `PortError` values and traits, and the texts of the other errors of the
//! ports and the dispatch.

use hypha_core::dispatch::LimitError;
use hypha_core::port::dispatch::{RunReport, StopReason};
use hypha_core::port::{PortError, ReplyError, ServiceError};

fn assert_copy<T: Copy>() {}
fn assert_error<T: core::error::Error>() {}

#[test]
fn port_error_has_standard_error_traits() {
    assert_copy::<PortError>();
    assert_error::<PortError>();
    let error = PortError::Backend(7);
    let copied = error;
    assert_eq!(error, copied);
}

#[test]
fn port_error_formats_each_variant() {
    let cases = [
        (PortError::PoolExhausted, "no free buffer; the message is dropped"),
        (PortError::BorrowLimit, "the subscriber holds its maximum loan budget"),
        (
            PortError::TooLarge { requested: 9, limit: 8 },
            "a buffer of 9 bytes is over the 8 byte limit",
        ),
        (PortError::Disconnected, "the endpoint is closed"),
        (PortError::NotAvailable, "the requested endpoint is not available"),
        (PortError::ResourceLimit, "the endpoint resource limit was reached"),
        (PortError::InvalidTopic, "the topic name was refused"),
        (PortError::InvalidArgument, "the arguments cannot be used together"),
        (PortError::Backend(7), "the transport failed with code 7"),
    ];

    for (error, expected) in cases {
        assert_eq!(error.to_string(), expected);
    }
}

/// The refusals a port carries up as text, and the transport cause each one keeps (#193).
#[test]
fn the_other_refusals_format_each_variant_and_keep_their_cause() {
    let cases = [
        (LimitError::Zero.to_string(), "a dispatch limit was zero"),
        (
            LimitError::BatchAboveBudget.to_string(),
            "the batch size was larger than the dispatch budget",
        ),
        (
            LimitError::TooManyRegistrations.to_string(),
            "the registration count was above the supported maximum",
        ),
        (ReplyError::UnknownRequest.to_string(), "no such request"),
        (
            ReplyError::TooLarge { requested: 9, limit: 8 }.to_string(),
            "the response has 9 bytes, above the bound of 8",
        ),
        (ReplyError::Disconnected.to_string(), "the client is gone"),
        (ReplyError::Port(PortError::Backend(3)).to_string(), "the transport failed with code 3"),
    ];
    for (text, expected) in cases {
        assert_eq!(text, expected);
    }
    assert_eq!(
        ServiceError::from(PortError::Disconnected),
        ServiceError::Port(PortError::Disconnected)
    );
    let report = RunReport::setup_failed(PortError::InvalidTopic);
    assert_eq!(report.reason, StopReason::SetupFailed);
    assert_eq!((report.error, report.attachment), (Some(PortError::InvalidTopic), None));
}

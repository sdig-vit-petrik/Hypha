//! Tests for `PortError` values and traits, and the setup-failure run report.

use hypha_core::port::PortError;
use hypha_core::port::dispatch::{RunReport, StopReason};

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
        (PortError::LoanLimit, "the publisher's callers hold all its loans"),
        (
            PortError::TooLarge { requested: 9, limit: 8 },
            "a buffer of 9 bytes is over the 8 byte limit",
        ),
        (PortError::Disconnected, "the endpoint is closed"),
        (PortError::NotAvailable, "the requested endpoint is not available"),
        (PortError::ResourceLimit, "the endpoint resource limit was reached"),
        (PortError::InvalidTopic, "the topic name was refused"),
        (PortError::InvalidArgument, "the arguments cannot be used together"),
        (PortError::Timeout, "the operation timed out"),
        (PortError::InvalidDomain, "the selected domain name is not valid"),
        (PortError::InvalidState, "the domain's shared files cannot be used by this process"),
        (PortError::Backend(7), "the transport failed with code 7"),
        (
            PortError::Callback { attachment: 3, status: 7 },
            "a callback of attachment 3 failed with status 7",
        ),
    ];

    for (error, expected) in cases {
        assert_eq!(error.to_string(), expected);
    }
}

/// A setup failure keeps the port error that caused it (#193).
#[test]
fn a_setup_failure_report_keeps_the_port_error() {
    let report = RunReport::setup_failed(PortError::InvalidTopic);
    assert_eq!(report.reason, StopReason::SetupFailed);
    assert_eq!((report.error, report.attachment), (Some(PortError::InvalidTopic), None));
}

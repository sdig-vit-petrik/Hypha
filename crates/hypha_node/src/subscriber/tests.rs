//! Unit tests of the subscriber's absence watch, refusal report and drain-receive rule.

mod no_publisher_watch_tests {
    use super::super::no_publisher::NoPublisherWatch;
    use std::time::{Duration, Instant};

    #[test]
    fn an_absence_is_reported_once_after_the_delay() {
        let start = Instant::now();
        let watch = NoPublisherWatch::new(Duration::from_secs(5), start);
        let at = |seconds| start + Duration::from_secs(seconds);
        assert!(!watch.observe(false, at(4)));
        assert!(!watch.observe(false, start + Duration::from_nanos(4_999_999_999)));
        assert!(watch.observe(false, at(5)), "the first report");
        assert!(!watch.observe(false, at(20)), "the same absence is said once");
    }

    #[test]
    fn a_publisher_rearms_the_watch_at_most_every_ten_seconds_and_zero_never_warns() {
        let start = Instant::now();
        let watch = NoPublisherWatch::new(Duration::from_secs(5), start);
        let at = |seconds| start + Duration::from_secs(seconds);
        assert!(watch.observe(false, at(6)));
        assert!(!watch.observe(true, at(7)));
        assert!(!watch.observe(false, at(8)), "the delay starts again");
        assert!(!watch.observe(false, at(13)), "a new absence within ten seconds waits");
        assert!(watch.observe(false, at(16)), "and is reported after the quiet time");

        let silent = NoPublisherWatch::new(Duration::ZERO, start);
        assert!(!silent.observe(false, at(100)));
        assert!(silent.due(1), "the stream is still checked");
    }

    #[test]
    fn the_stream_is_checked_once_per_second_or_once_per_shorter_delay() {
        let second = 1_000_000_000;
        let watch = NoPublisherWatch::new(Duration::from_secs(5), Instant::now());
        assert!(watch.due(7));
        assert!(!watch.due(7 + second - 1));
        assert!(watch.due(7 + second));

        let short = NoPublisherWatch::new(Duration::from_millis(100), Instant::now());
        assert!(short.due(7));
        assert!(!short.due(7 + 99_000_000));
        assert!(short.due(7 + 100_000_000));
    }
}

mod drain_receive_rule_tests {
    use super::super::{ReceiveFailure, end_drain_on_failure};
    use crate::status::Error;

    #[test]
    fn a_transport_failure_ends_the_drain_as_an_empty_queue_and_is_reported_once_per_episode() {
        let failure = || Err::<Option<u8>, _>(ReceiveFailure::Transport(Error::Backend));
        assert_eq!(end_drain_on_failure(failure(), false), (Ok(None), Some(Error::Backend)));
        assert_eq!(end_drain_on_failure(failure(), true), (Ok(None), None), "the same episode");
    }

    #[test]
    fn a_sample_an_empty_queue_and_a_refused_frame_are_not_failures() {
        let refused = Err::<Option<u8>, _>(ReceiveFailure::Refused(Error::CorruptPayload));
        assert_eq!(end_drain_on_failure(Ok(Some(7_u8)), true), (Ok(Some(7)), None));
        assert_eq!(end_drain_on_failure(Ok(None::<u8>), true), (Ok(None), None));
        assert_eq!(end_drain_on_failure(refused, true), (Err(Error::CorruptPayload), None));
    }
}

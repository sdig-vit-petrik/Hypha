//! Checked arithmetic of the two clock domains: a result in range, and `None` past it.

use hypha_time::{Duration, FrameworkTime, MonotonicTime};

/// The same rows for each domain type: they differ only in the type.
macro_rules! checked_arithmetic {
    ($test:ident, $domain:ty) => {
        #[test]
        fn $test() {
            let ten = <$domain>::from_nanos(10);
            let span = Duration::from_nanos(4);
            assert_eq!(ten.checked_add(span), Some(<$domain>::from_nanos(14)));
            assert_eq!(ten.checked_sub(span), Some(<$domain>::from_nanos(6)));
            assert_eq!(ten.checked_sub(Duration::from_nanos(-4)), Some(<$domain>::from_nanos(14)));

            let latest = <$domain>::from_nanos(i64::MAX);
            let earliest = <$domain>::from_nanos(i64::MIN);
            assert_eq!(latest.checked_add(Duration::from_nanos(1)), None);
            assert_eq!(earliest.checked_sub(Duration::from_nanos(1)), None);
            assert_eq!(latest.checked_add(Duration::from_nanos(0)), Some(latest));

            let gap = Duration::from_nanos(6);
            assert_eq!(ten.checked_duration_since(<$domain>::from_nanos(4)), Some(gap));
            assert_eq!(<$domain>::from_nanos(4).checked_duration_since(ten), Some(-gap));
            assert_eq!(latest.checked_duration_since(earliest), None);
        }
    };
}

checked_arithmetic!(monotonic_time_checks_its_arithmetic, MonotonicTime);
checked_arithmetic!(framework_time_checks_its_arithmetic, FrameworkTime);

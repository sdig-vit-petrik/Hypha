//! The figures the tools show: a window over the newest messages of a stream, by the send
//! stamp of each frame, and bytes and rates as text.
//!
//! `hypha topic hz`, `hypha topic bw` and `hypha top` read one [`StampWindow`], so they show
//! one rate for one stream. The stamps are the sender's: a figure does not depend on when the
//! tool looks, nor on how late it took a sample.

use std::collections::VecDeque;
use std::time::Duration;

use crate::{approx_f64, approx_f64_usize};

/// The newest messages of one stream: the send stamp and the size of each, in arrival order.
#[derive(Debug, Clone)]
pub struct StampWindow {
    samples: VecDeque<(u64, usize)>,
    max_messages: usize,
    max_span_nanos: u64,
}

/// What a [`StampWindow`] holds, as figures.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowFigures {
    /// Messages a second: the gaps between the window's messages, averaged.
    pub rate_hz: f64,
    /// Bytes a second between the first and the last stamp.
    pub bytes_per_sec: f64,
    /// The mean size of a message, in bytes.
    pub mean_size: f64,
    /// The messages in the window.
    pub messages: usize,
    /// The seconds from the first stamp to the last; 0 when the last is not the later one.
    pub span_sec: f64,
    /// The shortest gap between two messages, in seconds. A stamp older than the one before
    /// it, from another publisher, makes a negative gap.
    pub min_gap_sec: f64,
    /// The longest gap, in seconds.
    pub max_gap_sec: f64,
    /// The standard deviation of the gaps, in seconds.
    pub std_dev_sec: f64,
}

impl StampWindow {
    /// A window of at most `max_messages`, each sent within `max_span` of the newest.
    #[must_use]
    pub fn new(max_messages: usize, max_span: Duration) -> Self {
        Self {
            samples: VecDeque::new(),
            max_messages,
            max_span_nanos: u64::try_from(max_span.as_nanos()).unwrap_or(u64::MAX),
        }
    }

    /// Records one message of `size` bytes, sent at `stamp_nanos`.
    pub fn record(&mut self, stamp_nanos: u64, size: usize) {
        self.samples.push_back((stamp_nanos, size));
        let cutoff = stamp_nanos.saturating_sub(self.max_span_nanos);
        while self.samples.len() > self.max_messages
            || self.samples.front().is_some_and(|&(stamp, _)| stamp < cutoff)
        {
            self.samples.pop_front();
        }
    }

    /// The figures of the window; `None` before it holds two messages.
    #[must_use]
    pub fn figures(&self) -> Option<WindowFigures> {
        let (&(first, _), &(last, _)) = (self.samples.front()?, self.samples.back()?);
        let messages = self.samples.len();
        if messages < 2 {
            return None;
        }
        let gaps: Vec<f64> = self
            .samples
            .iter()
            .zip(self.samples.iter().skip(1))
            .map(|(&(earlier, _), &(later, _))| signed_seconds(earlier, later))
            .collect();
        let gap_count = approx_f64_usize(gaps.len());
        let signed_span = signed_seconds(first, last);
        let mean_gap = signed_span / gap_count;
        let variance = gaps.iter().map(|gap| (gap - mean_gap).powi(2)).sum::<f64>() / gap_count;
        let total_bytes = approx_f64_usize(self.samples.iter().map(|&(_, size)| size).sum());
        let span_sec = signed_span.max(0.0);
        let positive = |figure: f64| if span_sec > 0.0 { figure / span_sec } else { 0.0 };
        Some(WindowFigures {
            rate_hz: positive(gap_count),
            bytes_per_sec: positive(total_bytes),
            mean_size: total_bytes / approx_f64_usize(messages),
            messages,
            span_sec,
            min_gap_sec: gaps.iter().copied().fold(f64::INFINITY, f64::min),
            max_gap_sec: gaps.iter().copied().fold(f64::NEG_INFINITY, f64::max),
            std_dev_sec: variance.sqrt(),
        })
    }
}

/// The seconds from `earlier` to `later`, negative when `later` is the older stamp.
fn signed_seconds(earlier: u64, later: u64) -> f64 {
    let magnitude = approx_f64(later.abs_diff(earlier)) / 1e9;
    if later >= earlier { magnitude } else { -magnitude }
}

const KIB: f64 = 1024.0;
const MIB: f64 = KIB * 1024.0;
const GIB: f64 = MIB * 1024.0;

/// A byte count in the largest binary unit that keeps it above one: `512 B`, `1.5 KB`,
/// `2.25 MB`, `1.00 GB`.
#[must_use]
pub fn format_bytes(bytes: u64) -> String {
    let value = approx_f64(bytes);
    if value >= GIB {
        format!("{:.2} GB", value / GIB)
    } else if value >= MIB {
        format!("{:.2} MB", value / MIB)
    } else if value >= KIB {
        format!("{:.1} KB", value / KIB)
    } else {
        format!("{bytes} B")
    }
}

/// Bytes a second, in KB/s, MB/s or GB/s.
#[must_use]
pub fn format_bandwidth(bytes_per_sec: f64) -> String {
    if bytes_per_sec >= GIB {
        format!("{:.2} GB/s", bytes_per_sec / GIB)
    } else if bytes_per_sec >= MIB {
        format!("{:.2} MB/s", bytes_per_sec / MIB)
    } else {
        format!("{:.1} KB/s", bytes_per_sec / KIB)
    }
}

/// Messages a second, in Hz or kHz.
#[must_use]
pub fn format_rate(hz: f64) -> String {
    if hz >= 1000.0 { format!("{:.2} kHz", hz / 1000.0) } else { format!("{hz:.1} Hz") }
}

#[cfg(test)]
mod tests {
    use super::{StampWindow, format_bandwidth, format_bytes, format_rate};
    use std::time::Duration;

    const MS: u64 = 1_000_000;

    fn window_of(max_messages: usize, max_span: Duration, stamps: &[(u64, usize)]) -> StampWindow {
        let mut window = StampWindow::new(max_messages, max_span);
        for &(stamp, size) in stamps {
            window.record(stamp, size);
        }
        window
    }

    #[test]
    fn a_window_needs_two_messages() {
        assert!(window_of(10, Duration::MAX, &[]).figures().is_none());
        assert!(window_of(10, Duration::MAX, &[(5, 1)]).figures().is_none());
    }

    #[test]
    fn the_figures_come_from_the_send_stamps() {
        // Four messages 10 ms apart, then one 40 ms later: 4 gaps over 70 ms.
        let stamps = [(0, 100), (10 * MS, 100), (20 * MS, 100), (30 * MS, 100), (70 * MS, 600)];
        let figures = window_of(10, Duration::MAX, &stamps).figures().expect("five messages");
        assert_eq!(figures.messages, 5);
        assert!((figures.rate_hz - 4.0 / 0.07).abs() < 1e-9);
        assert!((figures.span_sec - 0.07).abs() < 1e-12);
        assert!((figures.bytes_per_sec - 1000.0 / 0.07).abs() < 1e-6);
        assert!((figures.mean_size - 200.0).abs() < 1e-12);
        assert!((figures.min_gap_sec - 0.01).abs() < 1e-12);
        assert!((figures.max_gap_sec - 0.04).abs() < 1e-12);
        // Gaps 10, 10, 10, 40 ms around their mean of 17.5 ms.
        assert!((figures.std_dev_sec - 0.012_990_381).abs() < 1e-9);
    }

    #[test]
    fn a_window_keeps_its_newest_messages_by_count_and_by_span() {
        // (case, messages kept, span kept, stamps in ms, messages left)
        let cases: [(&str, usize, Duration, &[u64], usize); 4] = [
            ("unbounded", usize::MAX, Duration::MAX, &[0, 1, 2, 3], 4),
            ("by count", 2, Duration::MAX, &[0, 1, 2, 3], 2),
            ("by span", usize::MAX, Duration::from_millis(15), &[0, 10, 20, 30], 2),
            ("the edge of the span stays", usize::MAX, Duration::from_millis(20), &[0, 10, 20], 3),
        ];
        for (case, max_messages, max_span, stamps, left) in cases {
            let stamps: Vec<(u64, usize)> = stamps.iter().map(|ms| (ms * MS, 1)).collect();
            let messages = window_of(max_messages, max_span, &stamps).figures().map(|f| f.messages);
            assert_eq!(messages, Some(left), "{case}");
        }
    }

    #[test]
    fn stamps_that_do_not_advance_give_no_rate() {
        for stamps in [[(5, 1), (5, 1)], [(3 * MS, 1), (2 * MS, 1)]] {
            let figures = window_of(10, Duration::MAX, &stamps).figures().expect("two");
            assert!(figures.rate_hz.abs() < f64::EPSILON, "{stamps:?}");
            assert!(figures.bytes_per_sec.abs() < f64::EPSILON, "{stamps:?}");
            assert!(figures.span_sec.abs() < f64::EPSILON, "{stamps:?}");
        }
    }

    #[test]
    fn bytes_and_rates_read_in_their_largest_unit() {
        assert_eq!(format_bytes(512), "512 B");
        assert_eq!(format_bytes(1536), "1.5 KB");
        assert_eq!(format_bytes(3 * 1024 * 1024 / 2), "1.50 MB");
        assert_eq!(format_bytes(2 * 1024 * 1024 * 1024), "2.00 GB");
        assert_eq!(format_bandwidth(512.0), "0.5 KB/s");
        assert_eq!(format_bandwidth(2.5 * 1024.0 * 1024.0), "2.50 MB/s");
        assert_eq!(format_bandwidth(1024.0 * 1024.0 * 1024.0), "1.00 GB/s");
        assert_eq!(format_rate(9.96), "10.0 Hz");
        assert_eq!(format_rate(2500.0), "2.50 kHz");
    }
}

//! The load of the host: CPU, memory, uptime and file systems, read from the operating
//! system for the screens of a technician.
//!
//! CPU, memory and uptime come from Linux's `/proc`. On any other system they are `None`.

use std::path::Path;
use std::time::Duration;

use crate::approx_f64;

/// Bytes in use of a whole: memory, or a file system.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Space {
    /// The bytes in use, or not free to an unprivileged process.
    pub used: u64,
    /// The size.
    pub total: u64,
}

/// What the host uses. A figure that cannot be read is `None`.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct HostUsage {
    /// Percent of all cores together, 0 to 100, over the last sample interval; `None` until
    /// two samples.
    pub cpu_percent: Option<f64>,
    /// The memory not available to a new process.
    pub memory: Option<Space>,
    /// The time since boot.
    pub uptime: Option<Duration>,
}

/// CPU time since boot of all cores, in the kernel's ticks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
struct Counters {
    busy: u64,
    total: u64,
}

/// Keeps the previous CPU counters to turn them into a rate.
#[derive(Debug, Default)]
pub struct HostSampler {
    previous: Option<Counters>,
}

impl HostSampler {
    /// Reads the host now.
    pub fn sample(&mut self) -> HostUsage {
        let read = |path: &str| std::fs::read_to_string(path).ok();
        HostUsage {
            cpu_percent: self.cpu(read("/proc/stat").and_then(|text| cpu_counters(&text))),
            memory: read("/proc/meminfo").and_then(|text| meminfo(&text)),
            uptime: read("/proc/uptime").and_then(|text| uptime(&text)),
        }
    }

    fn cpu(&mut self, now: Option<Counters>) -> Option<f64> {
        let before = std::mem::replace(&mut self.previous, now);
        percent(before?, now?)
    }
}

/// The space of the file system that holds `path`, or `None` when it cannot be read.
#[must_use]
pub fn space(path: &Path) -> Option<Space> {
    let space = crate::sys::filesystem_space(path).ok()?;
    Some(Space { used: space.total.checked_sub(space.free)?, total: space.total })
}

/// The first line of `/proc/stat`: user, nice, system, idle, iowait, irq, softirq and steal.
/// The guest times after them are in user and nice already.
fn cpu_counters(text: &str) -> Option<Counters> {
    let fields = text.lines().find_map(|line| line.strip_prefix("cpu "))?;
    let ticks: Vec<u64> =
        fields.split_whitespace().take(8).map(|t| t.parse().ok()).collect::<Option<_>>()?;
    let [_, _, _, idle, iowait, _, _, _] = ticks[..] else {
        return None;
    };
    let total = ticks.iter().try_fold(0_u64, |sum, t| sum.checked_add(*t))?;
    Some(Counters { busy: total.checked_sub(idle)?.checked_sub(iowait)?, total })
}

fn percent(before: Counters, now: Counters) -> Option<f64> {
    let total = now.total.checked_sub(before.total).filter(|total| *total > 0)?;
    let busy = now.busy.checked_sub(before.busy)?;
    Some(approx_f64(busy) / approx_f64(total) * 100.0)
}

fn meminfo(text: &str) -> Option<Space> {
    let total = crate::proc_usage::parse_status_kib(text, "MemTotal:")?;
    let available = crate::proc_usage::parse_status_kib(text, "MemAvailable:")?;
    Some(Space { used: total.checked_sub(available)?, total })
}

fn uptime(text: &str) -> Option<Duration> {
    let seconds = text.split_whitespace().next()?.parse().ok()?;
    Duration::try_from_secs_f64(seconds).ok()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cpu_counters_split_busy_from_idle_and_waiting() {
        let stat = "cpu  100 0 50 800 50 0 0 0 7 0\ncpu0 1 2 3 4 5 6 7 8\n";
        assert_eq!(cpu_counters(stat), Some(Counters { busy: 150, total: 1000 }));
        for bad in ["intr 5\n", "cpu  1 2 3\n", "cpu  1 2 3 4 x 6 7 8\n", ""] {
            assert_eq!(cpu_counters(bad), None, "{bad:?}");
        }
    }

    #[test]
    fn cpu_percent_is_the_busy_part_of_the_time_between_two_readings() {
        let before = Counters { busy: 150, total: 1000 };
        assert_eq!(percent(before, Counters { busy: 250, total: 1200 }), Some(50.0));
        assert_eq!(percent(before, before), None, "no time went by");
        assert_eq!(percent(before, Counters { busy: 100, total: 1200 }), None, "went back");
    }

    #[test]
    fn used_memory_is_what_is_not_available() {
        let text = "MemTotal:  1000 kB\nMemFree:  1 kB\nMemAvailable:  400 kB\n";
        assert_eq!(meminfo(text), Some(Space { used: 600 * 1024, total: 1000 * 1024 }));
        assert_eq!(meminfo("MemTotal: 1000 kB\n"), None);
    }

    #[test]
    fn uptime_is_the_first_number() {
        assert_eq!(uptime("12.50 40.00\n"), Some(Duration::from_millis(12_500)));
        assert_eq!(uptime("x"), None);
    }

    #[test]
    fn a_sampler_has_a_cpu_figure_from_the_second_reading() {
        let mut sampler = HostSampler::default();
        assert_eq!(sampler.cpu(Some(Counters { busy: 0, total: 100 })), None);
        assert_eq!(sampler.cpu(Some(Counters { busy: 25, total: 200 })), Some(25.0));
        assert_eq!(sampler.cpu(None), None, "a reading that failed");
        assert_eq!(sampler.cpu(Some(Counters { busy: 50, total: 300 })), None, "starts again");
    }

    #[test]
    #[cfg_attr(miri, ignore = "Miri cannot call statvfs")]
    fn the_space_of_a_directory_is_read_and_a_missing_one_has_none() {
        let temp = space(&std::env::temp_dir()).expect("the space of the temporary directory");
        assert!(temp.total > 0 && temp.used <= temp.total);
        assert_eq!(space(Path::new("/no/such/directory")), None);
    }

    #[cfg(target_os = "linux")]
    #[test]
    fn this_host_can_be_read() {
        let usage = HostSampler::default().sample();
        assert!(usage.memory.is_some_and(|memory| memory.total > 0));
        assert!(usage.uptime.is_some());
        assert_eq!(usage.cpu_percent, None, "one reading has no rate");
    }
}

//! Whether a bounded publisher's full pool fits into `/dev/shm`.
//!
//! A port reserves each chunk whole when it makes it: the base chunk at the publisher's
//! creation, a subscriber's queue at its admission. A chunk that finds no room is refused
//! (`PortError::ResourceLimit`, or a subscriber that waits), never a SIGBUS. The check warns
//! at the creation of a bounded publisher when its port for its subscribers cannot fit what
//! is free, or takes more than half of the whole `/dev/shm`, which the topics of a domain
//! share.

use std::path::Path;

/// The share of the whole `/dev/shm`, in percent, above which one full pool is warned of.
const LARGE_SHARE_PERCENT: u64 = 50;

/// What a full pool of `need` bytes makes of the `free` bytes of a `/dev/shm` of `total`.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Fit {
    /// It fits, and leaves the rest of the topics room.
    Fits,
    /// It fits what is free, but takes more than [`LARGE_SHARE_PERCENT`] of the whole.
    LargeShare,
    /// It cannot become resident in what is free.
    Shortfall,
}

/// Judge a pool of `need` bytes against the `free` and `total` bytes of `/dev/shm`.
fn judge(need: u64, free: u64, total: u64) -> Fit {
    if need > free {
        return Fit::Shortfall;
    }
    let share_limit = total.saturating_mul(LARGE_SHARE_PERCENT) / 100;
    if need > share_limit { Fit::LargeShare } else { Fit::Fits }
}

/// Warn when a full pool of `samples` slots of `payload` bytes for `topic` cannot fit in the
/// free space of `/dev/shm`, or takes a large share of the whole.
pub(crate) fn check(topic: &str, samples: usize, payload: usize) {
    const SHM_DIR: &str = crate::domain::SHARED_MEMORY_ROOT;
    let (free, total) = match hypha_sys::filesystem_space(Path::new(SHM_DIR)) {
        Ok(space) => (space.free, space.total),
        // COVERAGE: statvfs of `/dev/shm` fails only when that mount is gone, and then the
        // domain directory under it could not exist for this call to be made. The check
        // logs a warning and the publisher is created without it.
        Err(cause) => {
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{topic}': cannot read the free space of {SHM_DIR}: {cause}");
            return;
        }
    };
    let need = u64::try_from(samples.saturating_mul(crate::layout::slot_size(payload)))
        .unwrap_or(u64::MAX);
    match judge(need, free, total) {
        Fit::Fits => {}
        Fit::LargeShare => {
            // COVERAGE: the free space of the host's `/dev/shm` against its size picks this arm,
            // and no test sets it; `judge` is tested for the choice and the arm only logs.
            log::warn!(target: "hypha/transport",
            "hypha_shm: topic '{topic}': a full publisher pool takes {need} bytes of the {total} bytes of \
             {SHM_DIR} ({samples} samples of {payload} bytes), more than {LARGE_SHARE_PERCENT} %, and the other \
             topics of the domain share it. Lower the topic's payload limit or its subscribers' queue depths, \
             or enlarge {SHM_DIR} (container: shm_size or the tmpfs volume).");
        }
        Fit::Shortfall => log::warn!(target: "hypha/transport",
            "hypha_shm: topic '{topic}': a full publisher pool needs {need} bytes of shared memory \
             ({samples} samples of {payload} bytes); {SHM_DIR} has {free} bytes free. A subscriber whose queue \
             finds no room waits and the publisher's sends go on. Enlarge {SHM_DIR} (container: shm_size or \
             the tmpfs volume) or lower the topic's payload limit."),
    }
}

#[cfg(test)]
mod tests {
    use super::{Fit, check, judge};
    use crate::test_log::{install, logged};

    /// A pool that cannot fit the free space is warned of, with the topic, the bytes it needs
    /// and the way out.
    #[test]
    fn a_pool_that_cannot_fit_is_warned_of_by_topic() {
        install();
        check("/shm_capacity_shortfall", usize::MAX, 1 << 20);
        let line = "topic '/shm_capacity_shortfall': a full publisher pool needs ";
        assert!(logged(log::Level::Warn, line));
        assert!(logged(log::Level::Warn, "lower the topic's payload limit"));
    }

    #[test]
    fn a_pool_is_judged_against_the_free_space_and_its_share_of_the_whole() {
        let gib = 1_u64 << 30;
        assert_eq!(judge(gib, 4 * gib, 4 * gib), Fit::Fits);
        assert_eq!(judge(2 * gib, 4 * gib, 4 * gib), Fit::Fits, "exactly half is not above it");
        assert_eq!(judge(2 * gib + 1, 4 * gib, 4 * gib), Fit::LargeShare);
        assert_eq!(judge(gib + 1, gib, 4 * gib), Fit::Shortfall, "free space decides first");
        // A /dev/shm that is mostly used: the pool fits the rest but takes half of the whole.
        assert_eq!(judge(3 * gib, 3 * gib, 4 * gib), Fit::LargeShare);
        assert_eq!(judge(0, 0, 0), Fit::Fits);
    }
}

//! Whether a bounded publisher's segment fits into `/dev/shm`.
//!
//! The payload slots are reserved when the segment is created, so a segment that cannot
//! fit fails then. The check comes first and says why: it warns when a full pool cannot
//! fit, or when one pool takes more than half of the whole `/dev/shm`: the topics of a
//! domain share it, and a pool that large leaves them little. In a bounded deployment
//! (`domain::bounded_memory`) it refuses the publisher instead.

use std::path::Path;

use hypha_core::port::PortError;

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

/// The backend code of a check that could not read the free space of `/dev/shm`.
const CHECK_FAILED: u32 = 8;

/// Refuse a pool of `samples` slots of `payload` bytes for `topic` that does not fit in the
/// free space of `/dev/shm`, and warn when it takes a large share of the whole. The segment
/// is reserved at creation, so a pool that does not fit now never works.
///
/// # Errors
/// [`PortError::Backend`] when the free space cannot be read, and
/// [`PortError::ResourceLimit`] when the pool cannot fit.
pub(crate) fn check(topic: &str, samples: usize, payload: usize) -> Result<(), PortError> {
    const SHM_DIR: &str = crate::domain::SHARED_MEMORY_ROOT;
    let (free, total) = hypha_sys::shm::space_of(Path::new(SHM_DIR)).map_err(|cause| {
        log::error!(target: "hypha/transport",
            "hypha_shm: topic '{topic}': cannot read the free space of {SHM_DIR}: {cause}");
        PortError::Backend(CHECK_FAILED)
    })?;
    let need = u64::try_from(samples.saturating_mul(crate::layout::slot_size(payload)))
        .unwrap_or(u64::MAX);
    let fit = judge(need, free, total);
    if fit == Fit::LargeShare {
        log::warn!(target: "hypha/transport",
            "hypha_shm: topic '{topic}': a full publisher pool takes {need} bytes of the {total} bytes of \
             /dev/shm ({samples} samples of {payload} bytes), more than {LARGE_SHARE_PERCENT} %, and the other \
             topics of the domain share it. Lower the topic's payload limit or its policy's subscribers or depth, \
             or enlarge /dev/shm (container: shm_size or the tmpfs volume).");
    }
    if fit == Fit::Shortfall {
        log::error!(target: "hypha/transport",
            "hypha_shm: topic '{topic}' needs {need} bytes of shared memory for its publisher pool \
             ({samples} samples of {payload} bytes); /dev/shm has {free} bytes free. Enlarge /dev/shm (container: shm_size or the tmpfs volume) or \
             lower the topic's payload limit.");
        return Err(PortError::ResourceLimit);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Fit, judge};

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

    #[test]
    fn a_pool_that_fits_is_accepted_and_one_larger_than_the_host_is_refused() {
        assert_eq!(super::check("/t", 2, 64), Ok(()));
        assert_eq!(
            super::check("/t", usize::MAX / 2, 1 << 20),
            Err(super::PortError::ResourceLimit)
        );
    }
}

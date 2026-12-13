//! The one stream shape of every topic, as every transport applies it.
//!
//! No endpoint configures a topic's service (#650). Every topic, the framework's own
//! included, admits up to [`MAX_PUBLISHERS`] publishers and [`MAX_SUBSCRIBERS`]
//! subscribers, and each subscriber asks for its own queue of 1 to [`MAX_QUEUE`] samples.
//! These are ceilings, not reservations: a transport takes memory for the endpoints and
//! messages a topic has now. A payload bound belongs to each publisher. A transport adds
//! the layout of its samples ([`pool_size`]) and its own diagnostics.

use crate::port::{PayloadCapacity, PortError};

/// The publishers one topic admits.
pub const MAX_PUBLISHERS: usize = 64;

/// The subscribers one topic admits.
pub const MAX_SUBSCRIBERS: usize = 64;

/// The deepest queue a subscriber may ask for: the capacity of every queue.
pub const MAX_QUEUE: usize = 256;

/// The queue of a subscriber that asks for none (depth 0).
pub const DEFAULT_QUEUE: usize = 32;

/// The samples a publisher keeps for a late subscriber (the latch).
pub const HISTORY_SIZE: usize = 1;

/// The samples one subscriber may hold received and not yet released.
pub const MAX_BORROWED_SAMPLES: usize = 2;

/// The most bytes of samples one subscriber's queue holds in one publisher's port: 64 MiB.
/// A queue of large messages is held to fewer samples than it asked for
/// ([`effective_queue`]); a full queue drops its oldest sample, counted, as any full queue.
pub const MAX_QUEUE_BYTES: usize = 64 << 20;

/// The most samples one publisher may hold on loan at once. A publisher that asks for more
/// is refused (`ResourceLimit`): each loan costs a slot of every port it has.
pub const MAX_LOANED_SAMPLES: usize = 64;

/// The queue a subscriber that asked for `depth` samples has in a port whose samples take
/// `sample_bytes` each: `depth`, held to [`MAX_QUEUE_BYTES`] and to one sample at least.
#[must_use]
pub fn effective_queue(depth: usize, sample_bytes: usize) -> usize {
    let most = MAX_QUEUE_BYTES.checked_div(sample_bytes).unwrap_or(MAX_QUEUE_BYTES).max(1);
    depth.min(most)
}

/// The queue of a subscriber that asked for `depth`: [`DEFAULT_QUEUE`] for 0.
///
/// # Errors
/// [`PortError::InvalidArgument`] for a depth above [`MAX_QUEUE`].
pub const fn queue_depth(depth: usize) -> Result<usize, PortError> {
    match depth {
        0 => Ok(DEFAULT_QUEUE),
        depth if depth > MAX_QUEUE => Err(PortError::InvalidArgument),
        depth => Ok(depth),
    }
}

/// Samples in the pool of one publisher for subscribers whose queues hold `depths`
/// samples: each queue full and its borrowed samples, the latch and the loans. A publisher
/// sizes its port by this for the subscribers it has, and grows it when more join.
#[must_use]
pub fn pool_samples_for(depths: impl IntoIterator<Item = usize>, loaned_samples: usize) -> usize {
    depths
        .into_iter()
        .map(|depth| depth.saturating_add(MAX_BORROWED_SAMPLES))
        .fold(0, usize::saturating_add)
        .saturating_add(HISTORY_SIZE)
        .saturating_add(loaned_samples)
}

/// The most samples the pool of one publisher holding `loaned_samples` loans can need:
/// [`MAX_SUBSCRIBERS`] queues of [`MAX_QUEUE`]. A port never grows past it.
#[must_use]
pub fn worst_case_pool_samples(loaned_samples: usize) -> usize {
    pool_samples_for(core::iter::repeat_n(MAX_QUEUE, MAX_SUBSCRIBERS), loaned_samples)
}

/// What the pool of one publisher takes: its samples and their size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PoolSize {
    /// Samples in the pool ([`pool_samples_for`]).
    pub samples: usize,
    /// Bytes of one sample carrying the payload bound: the headers and the payload, aligned.
    pub sample_bytes: usize,
    /// `samples * sample_bytes`: the shared memory a full pool takes. A sample is resident
    /// once written, so it is the most a publisher takes, reached when every subscriber's
    /// queue is full.
    pub bytes: u64,
}

/// The pool of one publisher for subscribers whose queues hold `depths` samples, holding
/// `loaned_samples` loans, whose samples take `sample_bytes` each in the transport's layout.
#[must_use]
pub fn pool_size(
    depths: impl IntoIterator<Item = usize>,
    loaned_samples: usize,
    sample_bytes: usize,
) -> PoolSize {
    let samples = pool_samples_for(depths, loaned_samples);
    let bytes = u64::try_from(samples.saturating_mul(sample_bytes)).unwrap_or(u64::MAX);
    PoolSize { samples, sample_bytes, bytes }
}

/// The payload limit of a publisher that asked for `requested`, of a type whose encoded
/// size is `fixed` when it is fixed. A fixed-size type is bounded to its exact size,
/// whatever was asked, and to one byte at least (an empty message).
///
/// # Errors
/// [`PortError::InvalidArgument`] for a limit of zero on a variable-size type.
pub fn resolve_payload(
    requested: PayloadCapacity,
    fixed: Option<usize>,
) -> Result<PayloadCapacity, PortError> {
    match (requested, fixed) {
        (_, Some(size)) => Ok(PayloadCapacity::Bounded(size.max(1))),
        (PayloadCapacity::Bounded(0), None) => Err(PortError::InvalidArgument),
        (capacity, None) => Ok(capacity),
    }
}

#[cfg(test)]
mod tests {
    use super::{
        DEFAULT_QUEUE, MAX_QUEUE, MAX_QUEUE_BYTES, effective_queue, pool_samples_for, pool_size,
        queue_depth, resolve_payload, worst_case_pool_samples,
    };
    use crate::port::{PayloadCapacity, PortError};

    #[test]
    fn a_queue_depth_of_zero_is_the_default_and_one_past_the_ceiling_is_refused() {
        let rows = [
            (0, Ok(DEFAULT_QUEUE)),
            (1, Ok(1)),
            (MAX_QUEUE, Ok(MAX_QUEUE)),
            (MAX_QUEUE + 1, Err(PortError::InvalidArgument)),
            (usize::MAX, Err(PortError::InvalidArgument)),
        ];
        for (depth, expected) in rows {
            assert_eq!(queue_depth(depth), expected, "{depth}");
        }
    }

    /// A queue holds at most 64 MiB of samples in one port, and one sample at least.
    #[test]
    fn a_queue_of_large_samples_is_held_to_64_mib() {
        let rows = [
            (MAX_QUEUE, 4096, MAX_QUEUE),
            (MAX_QUEUE, MAX_QUEUE_BYTES / 100, 100),
            (32, 4 << 20, 16),
            (32, 2 << 20, 32),
            (5, MAX_QUEUE_BYTES + 1, 1),
            (5, usize::MAX, 1),
            (7, 0, 7),
        ];
        for (depth, sample_bytes, held) in rows {
            assert_eq!(effective_queue(depth, sample_bytes), held, "{depth} of {sample_bytes}");
        }
    }

    #[test]
    fn a_pool_holds_each_queue_and_its_borrows_the_latch_and_the_loans() {
        assert_eq!(pool_samples_for([2, 2], 2), 2 * (2 + 2) + 1 + 2);
        assert_eq!(pool_samples_for([], 2), 1 + 2);
        assert_eq!(worst_case_pool_samples(2), 64 * (256 + 2) + 1 + 2);
        let mono = pool_size([2, 2], 2, 5_000_152);
        assert_eq!(mono.samples, 11);
        assert_eq!(mono.bytes, 11 * 5_000_152);
    }

    #[test]
    fn a_fixed_type_is_bounded_to_its_size_and_a_variable_one_keeps_its_request() {
        assert_eq!(
            resolve_payload(PayloadCapacity::Growable, Some(8)),
            Ok(PayloadCapacity::Bounded(8))
        );
        assert_eq!(
            resolve_payload(PayloadCapacity::Bounded(7), Some(8)),
            Ok(PayloadCapacity::Bounded(8))
        );
        assert_eq!(
            resolve_payload(PayloadCapacity::Bounded(0), Some(0)),
            Ok(PayloadCapacity::Bounded(1))
        );
        assert_eq!(resolve_payload(PayloadCapacity::Growable, None), Ok(PayloadCapacity::Growable));
        assert_eq!(
            resolve_payload(PayloadCapacity::Bounded(300), None),
            Ok(PayloadCapacity::Bounded(300))
        );
        assert_eq!(
            resolve_payload(PayloadCapacity::Bounded(0), None),
            Err(PortError::InvalidArgument)
        );
    }
}

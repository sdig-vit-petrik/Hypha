//! When a port makes and releases files: the admission of waiting subscribers and the
//! class growth at a loan or the graph event, the tries of a failed growth on steady time,
//! and the shrink (`docs/architecture/shm-transport.md` §6.5). Files are made with no port
//! lock held, under the growth mutex.

use std::sync::{MutexGuard, TryLockError};

use hypha_core::port::PortError;
use hypha_core::port::qos::{MAX_BORROWED_SAMPLES, effective_queue};

use super::{Made, Owner, Plan, Port, Reader, Retry, SECOND, SHRINK_AFTER_NANOS, release_chunk};
use crate::chunk::{Refused, RegionChunk, SlotChunk, page, region_chunk_path};
use crate::layout::{GrowthStatus, RANKS, rank_base, rank_len, rank_of, slot_size};
use crate::locked;
use crate::publisher::Shared;
use crate::registry::{Access, Registry};

/// The growth mutex, or `None` while another thread holds it.
fn try_growth(shared: &Shared) -> Option<MutexGuard<'_, ()>> {
    match shared.growth.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Make the files of `plan` with no port lock held. What was made before a refusal is
/// kept: a chunk made for a subscriber stays, counted.
fn make(shared: &Shared, plan: &Plan) -> (Made, Option<Refused>) {
    let stream = shared.control.directory();
    let port = shared.port_id;
    let page = page();
    let mut made = Made::default();
    for &rank in &plan.high_ranks {
        if let Err(refused) = crate::chunk::reserve_high(stream, port, rank, page) {
            return (made, Some(refused));
        }
    }
    made.high = !plan.high_ranks.is_empty() || plan.whole;
    for &rank in &plan.regions {
        match RegionChunk::make(stream, port, rank, page, plan.whole) {
            Ok(Some(region)) => made.regions.push(region),
            Ok(None) => return (made, None),
            Err(refused) => return (made, Some(refused)),
        }
    }
    for &(shape, owner) in &plan.chunks {
        match SlotChunk::make(stream, port, shape) {
            Ok(Some(file)) => made.chunks.push((file, owner)),
            Ok(None) => return (made, None),
            Err(refused) => return (made, Some(refused)),
        }
    }
    (made, None)
}

/// Before a loan of `size` bytes: grow the slot class when the loan needs it, admit the
/// subscribers that wait, and release what may go. A subscriber that waits for a try that is
/// due makes the loan wait for the growth another thread runs: a frame sent meanwhile would
/// miss a subscriber that was in the table before it.
///
/// # Errors
/// The error of a class growth the loan needs and that failed or is not due again yet.
pub(in crate::publisher) fn prepare_loan(shared: &Shared, size: usize) -> Result<(), PortError> {
    let (class, admit, shrink) = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        port.admit_ready(shared);
        let admit = port.has_waiting() && port.retry.due(shared.now());
        (size > port.max_payload, admit, port.may_shrink())
    };
    if class {
        grow_class(shared, size)?;
    }
    if admit {
        grow(shared, Wait::Yes);
    } else if shrink {
        grow(shared, Wait::No);
    }
    Ok(())
}

/// Whether a growth waits for one that another thread runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::publisher) enum Wait {
    /// Wait: a subscriber's admission is due.
    Yes,
    /// Skip: only the shrink is due, which the other thread runs too.
    No,
}

/// Loans that waited for another thread's growth, a test's count.
#[cfg(test)]
pub(crate) static GROWTH_WAITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Admit the waiting subscribers, making their regions and chunks when the last failure's
/// wait has passed, then release what may go. With [`Wait::No`] it is skipped while another
/// thread grows.
pub(in crate::publisher) fn grow(shared: &Shared, wait: Wait) {
    let _growth = match try_growth(shared) {
        Some(guard) => guard,
        None if wait == Wait::Yes => {
            #[cfg(test)]
            GROWTH_WAITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            locked(&shared.growth)
        }
        None => return,
    };
    let now = shared.now();
    let (plan, refused) = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        port.admit_ready(shared);
        if !port.has_waiting() || !port.retry.due(now) {
            (Plan::default(), None)
        } else {
            plan_admission(&mut port, shared)
        }
    };
    let (made, failed) = if plan.regions.is_empty() && plan.chunks.is_empty() {
        (Made::default(), None)
    } else {
        make(shared, &plan)
    };
    let regions = !made.regions.is_empty();
    {
        let mut port = locked(&shared.port);
        port.install(made, now.unwrap_or(u64::MAX));
        if regions {
            // Before the admission wakes them, so a woken subscriber finds its region.
            shared.control.bump_chunks();
        }
        port.admit_ready(shared);
        match failed.or(refused) {
            Some(refused) => fail(shared, &mut port, refused, now),
            None if !plan.chunks.is_empty() || regions => succeed(shared, &mut port),
            None => {}
        }
    }
    shrink(shared, now);
}

/// The plan of the regions and chunks the waiting subscribers lack.
fn plan_admission(port: &mut Port, shared: &Shared) -> (Plan, Option<Refused>) {
    let mut ranks: Vec<usize> = Vec::new();
    let mut wanted: Vec<(usize, Owner)> = Vec::new();
    let waiting: Vec<(usize, u64, usize)> = port.waiting().collect();
    for (slot, generation, depth) in waiting {
        let rank = rank_of(slot);
        if port.regions.get(rank).is_none_or(Option::is_none) && !ranks.contains(&rank) {
            ranks.push(rank);
        }
        if !port.owns_current(slot) {
            let slots = effective_queue(depth, port.slot_size).saturating_add(MAX_BORROWED_SAMPLES);
            wanted.push((slots, Owner::Reader { slot, generation }));
        }
    }
    let (slot_size, max_payload) = (port.slot_size, port.max_payload);
    port.plan(shared, ranks, &wanted, slot_size, max_payload)
}

/// Grow the slot class for a loan of `size` bytes: one chunk of the next power of two that
/// fits, holding the base and every admitted subscriber's queue at the new size. Loans and
/// sends of other threads go on in the old class meanwhile, whose chunks then only drain.
fn grow_class(shared: &Shared, size: usize) -> Result<(), PortError> {
    if shared.max_payload.is_some() {
        return Ok(());
    }
    let _growth = locked(&shared.growth);
    let now = shared.now();
    // The chunks an older class left free go first: their indices may be the room it needs.
    shrink(shared, now);
    let (plan, refused, payload) = {
        let mut port = locked(&shared.port);
        if size <= port.max_payload {
            return Ok(());
        }
        port.sync(shared);
        if !port.retry.due(now) {
            return Err(port.retry.cause.unwrap_or(PortError::ResourceLimit));
        }
        let payload = size.checked_next_power_of_two().unwrap_or(size);
        let slot_size = slot_size(payload);
        let readers = port.admitted;
        let slots = port
            .readers
            .iter()
            .filter_map(|reader| match *reader {
                Reader::Admitted { depth, .. } => {
                    Some(effective_queue(depth, slot_size).saturating_add(MAX_BORROWED_SAMPLES))
                }
                _ => None,
            })
            .fold(shared.max_loans.saturating_add(1), usize::saturating_add);
        let (plan, refused) =
            port.plan(shared, Vec::new(), &[(slots, Owner::Class { readers })], slot_size, payload);
        port.growing_class = refused.is_none();
        (plan, refused, payload)
    };
    if let Some(refused) = refused {
        let error = refused.error;
        fail(shared, &mut locked(&shared.port), refused, now);
        return Err(error);
    }
    let (made, failed) = make(shared, &plan);
    let mut port = locked(&shared.port);
    port.growing_class = false;
    let grown = made.chunks.iter().any(|(_, owner)| matches!(owner, Owner::Class { .. }));
    if grown {
        let now_at = now.unwrap_or(u64::MAX);
        for chunk in &mut port.chunks {
            if chunk.owned() {
                chunk.owners = 0;
                chunk.base = false;
                chunk.unowned_since = Some(now_at);
            }
        }
        let previous = port.max_payload;
        port.slot_size = slot_size(payload);
        port.max_payload = payload;
        port.install(made, now_at);
        succeed(shared, &mut port);
        log::info!(target: "hypha/transport",
            "hypha_shm: topic '{}' grew its slots from {previous} to {payload} bytes for a loan of {size}",
            shared.topic);
        return Ok(());
    }
    port.install(made, now.unwrap_or(u64::MAX));
    let refused = failed.unwrap_or_else(|| {
        Refused::with(GrowthStatus::Backend, "its stream was removed".to_owned())
    });
    let error = refused.error;
    fail(shared, &mut port, refused, now);
    Err(error)
}

/// Record a failed growth: the next try's time, the `STATUS` word, and a warning at the
/// first failure, then once a minute at most with the count held back.
fn fail(shared: &Shared, port: &mut Port, refused: Refused, now: Option<u64>) {
    port.retry.failed(now, refused.error);
    shared.control.set_status(shared.entry, Some(refused.status));
    let Some(held_back) = shared.growth_warnings.due(now.unwrap_or(u64::MAX)) else { return };
    port.retry.warned = true;
    let waiting = port.waiting().count();
    let wait = port.retry.next_at.saturating_sub(port.retry.last_try) / SECOND;
    log::warn!(target: "hypha/transport",
        "hypha_shm: topic '{}': the publisher cannot grow its port: {}: {}. Every subscriber it \
         admitted keeps every frame; {waiting} subscribers wait to be admitted. It tries again in \
         {wait} s ({held_back} warnings held back)",
        shared.topic, refused.status.cause(), refused.reason);
}

/// Record a growth that succeeded after failures: one info line when one was warned of.
fn succeed(shared: &Shared, port: &mut Port) {
    if port.retry.failures == 0 {
        return;
    }
    let (failures, warned) = (port.retry.failures, port.retry.warned);
    port.retry = Retry::default();
    shared.control.set_status(shared.entry, None);
    if warned {
        log::info!(target: "hypha/transport",
            "hypha_shm: topic '{}': the publisher grew its port after {failures} failed tries",
            shared.topic);
    }
}

/// Release what may go at `now`: an older class's chunk once free, an unowned chunk 10 s
/// after it lost its last owner once free, a region chunk 10 s after its rank emptied. The
/// caller holds the growth mutex.
fn shrink(shared: &Shared, now: Option<u64>) {
    let Some(now) = now else { return };
    let mut released = Vec::new();
    let mut idle_ranks = Vec::new();
    {
        let mut port = locked(&shared.port);
        if !port.may_shrink() {
            return;
        }
        for rank in 0..RANKS {
            let active = port.rank_active(rank);
            let has_region = port.regions.get(rank).is_some_and(Option::is_some);
            let idle = port.rank_idle_since.get_mut(rank);
            if let Some(idle) = idle {
                if active || !has_region {
                    *idle = None;
                } else if idle.is_none() {
                    *idle = Some(now);
                } else if idle.is_some_and(|since| now.saturating_sub(since) >= SHRINK_AFTER_NANOS)
                {
                    idle_ranks.push(rank);
                }
            }
        }
        let mut at = 0;
        while let Some(chunk) = port.chunks.get(at) {
            let older = chunk.file.shape.slot_size != port.slot_size;
            let expired = chunk
                .unowned_since
                .is_some_and(|since| now.saturating_sub(since) >= SHRINK_AFTER_NANOS);
            if !chunk.owned() && (older || expired) && port.is_free(chunk) {
                released.push(port.chunks.remove(at));
            } else {
                at = at.saturating_add(1);
            }
        }
    }
    for chunk in &released {
        release_chunk(shared, chunk);
    }
    let regions = release_regions(shared, &idle_ranks);
    let any = !released.is_empty() || regions;
    drop(released);
    if any {
        shared.control.bump_chunks();
    }
}

/// Release the region chunks of `ranks` (`SHM-K6`): under the registry write lock, after the
/// stream's table shows again that no slot of the rank is taken. True when one went.
fn release_regions(shared: &Shared, ranks: &[usize]) -> bool {
    if ranks.is_empty() {
        return false;
    }
    let Ok(registry) = Registry::lock(shared.session.directory(), Access::Write) else {
        return false;
    };
    let mut released = Vec::new();
    {
        let mut port = locked(&shared.port);
        for &rank in ranks {
            let taken = (rank_base(rank)..rank_base(rank).saturating_add(rank_len(rank)))
                .any(|slot| shared.control.subscriber(slot).is_some());
            if taken || port.rank_active(rank) {
                continue;
            }
            if let Some(region) = port.regions.get_mut(rank).and_then(Option::take) {
                released.push(region);
            }
            if let Some(idle) = port.rank_idle_since.get_mut(rank) {
                *idle = None;
            }
        }
    }
    for region in &released {
        crate::chunk::remove(&region_chunk_path(
            shared.control.directory(),
            shared.port_id,
            region.rank,
        ));
    }
    drop(registry);
    !released.is_empty()
}

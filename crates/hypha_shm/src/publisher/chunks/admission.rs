//! When a port makes and releases files: the admission of waiting subscribers and the
//! class growth at a loan or the graph event, the tries of a failed growth on steady time,
//! and the shrink (`docs/architecture/shm-transport.md` §6.5). Files are made with no port
//! lock held, under the growth mutex.

use std::sync::{MutexGuard, TryLockError};

use hypha_core::port::PortError;
use hypha_core::port::qos::{MAX_BORROWED_SAMPLES, effective_queue};

use super::{
    Made, Owner, Plan, Port, Reader, Retry, SECOND, SHRINK_AFTER_NANOS, release_chunk,
    release_chunks,
};
use crate::chunk::{Refused, RegionChunk, SlotChunk, page, region_chunk_path, slot_chunk_path};
use crate::layout::{RANKS, rank_base, rank_len, rank_of, slot_size};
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

/// Make the files of `plan` with no port lock held, smallest chunk first. Each region and
/// chunk is made on its own: a refusal leaves the others made, so a large queue that finds no
/// room keeps no small one waiting. What was made before a refusal is kept: a chunk made for
/// a subscriber stays, owned. The first refusal is returned.
fn make(shared: &Shared, plan: &Plan) -> (Made, Option<Refused>) {
    let stream = shared.control.directory();
    let port = shared.port_id;
    let page = page();
    let mut made = Made::default();
    let mut refused = None;
    for &rank in &plan.high_ranks {
        if let Err(cause) = crate::chunk::reserve_high(stream, port, rank, page) {
            // No chunk may take an index past the first page of the regions.
            return (made, Some(cause));
        }
    }
    made.high = !plan.high_ranks.is_empty() || plan.whole;
    for &rank in &plan.regions {
        match RegionChunk::make(stream, port, rank, page, plan.whole) {
            Ok(Some(region)) => made.regions.push(region),
            Ok(None) => return (made, refused),
            Err(cause) => {
                refused.get_or_insert(cause);
            }
        }
    }
    let mut chunks: Vec<&(crate::chunk::ChunkShape, Owner)> = plan.chunks.iter().collect();
    chunks.sort_by_key(|(shape, _)| shape.bytes());
    for &&(shape, owner) in &chunks {
        match SlotChunk::make(stream, port, shape) {
            Ok(Some(file)) => made.chunks.push((file, owner)),
            Ok(None) => return (made, refused),
            Err(cause) => {
                refused.get_or_insert(cause);
            }
        }
    }
    (made, refused)
}

/// Before a loan of `size` bytes: grow the slot class when the loan needs it, admit the
/// subscribers that wait, and release what may go. A subscriber that waits for a try that is
/// due makes the loan wait for the growth another thread runs: a frame sent meanwhile would
/// miss a subscriber that was in the table before it.
///
/// # Errors
/// The error of a class growth the loan needs and that failed or is not due again yet.
pub(in crate::publisher) fn prepare_loan(shared: &Shared, size: usize) -> Result<(), PortError> {
    let class = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        size > port.max_payload
    };
    if class {
        grow_class(shared, size)?;
    }
    tend(shared);
    Ok(())
}

/// Admit the subscribers whose admission is due, waiting for a growth another thread runs,
/// and release what may go, looking at most once a second of steady time: at a loan, at the
/// graph event and at the `WaitSet`'s housekeeping tick, so an idle publisher tends its port.
pub(in crate::publisher) fn tend(shared: &Shared) {
    let (admit, shrink) = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        port.admit_ready(shared);
        let admit = port.has_waiting() && port.retry.due(shared.now());
        // A chunk a reader pins keeps `may_shrink` true: look once a second, not each loan.
        let shrink = port.may_shrink()
            && shared.now().is_some_and(|now| {
                let due = now >= port.shrink_check_at;
                if due {
                    port.shrink_check_at = now.saturating_add(SECOND);
                }
                due
            });
        (admit, shrink)
    };
    if admit {
        grow(shared, Wait::Yes);
    } else if shrink {
        grow(shared, Wait::No);
    }
}

/// A test's hook: run once on this thread at a seam of a growth.
#[cfg(test)]
type Hook = std::cell::RefCell<Option<Box<dyn FnOnce()>>>;

#[cfg(test)]
thread_local! {
    /// Run once on this thread after a growth made its files and before it installs them.
    pub(crate) static AFTER_MAKE: Hook = std::cell::RefCell::new(None);
    /// Run once on this thread before a region release takes the registry lock.
    pub(crate) static BEFORE_REGION_RELEASE: Hook = std::cell::RefCell::new(None);
}

/// Run the hook in `hook`, once.
#[cfg(test)]
fn run_hook(hook: &'static std::thread::LocalKey<Hook>) {
    if let Some(run) = hook.with(|hook| hook.borrow_mut().take()) {
        run();
    }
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
            plan_admission(&mut port)
        }
    };
    release_chunks(shared, &plan.released);
    let (made, failed) = if plan.regions.is_empty() && plan.chunks.is_empty() {
        (Made::default(), None)
    } else {
        make(shared, &plan)
    };
    #[cfg(test)]
    run_hook(&AFTER_MAKE);
    let regions = !made.regions.is_empty();
    {
        let mut port = locked(&shared.port);
        // A subscriber may have left, or its slot been taken again, while the files were
        // made: the chunk goes to the subscriber that still waits at the planned generation.
        port.sync(shared);
        port.install(made, now.unwrap_or(u64::MAX));
        if regions {
            // Before the admission wakes them, so a woken subscriber finds its region.
            shared.control.bump_chunks();
        }
        port.admit_ready(shared);
        match failed.or(refused) {
            Some(refused) => fail(shared, &mut port, refused, now, Growth::Admission),
            None if !plan.chunks.is_empty() || regions => {
                succeed(shared, &mut port, Growth::Admission);
            }
            None => {}
        }
    }
    shrink(shared, now);
}

/// The plan of the regions and chunks the waiting subscribers lack.
fn plan_admission(port: &mut Port) -> (Plan, Option<Refused>) {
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
    port.plan(ranks, &wanted, slot_size, max_payload)
}

/// Grow the slot class for a loan of `size` bytes: slots of the next power of two that fits,
/// in a base chunk of the latch and the loans and a chunk of each admitted subscriber's queue
/// at the new size, owned as at an admission: a subscriber that leaves releases its chunk and
/// one that comes back adopts it. Loans and sends of other threads go on in the old class
/// meanwhile, whose chunks then only drain. All or none: chunks made before a refusal are
/// unlinked.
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
        if !port.class_retry.due(now) {
            return Err(port.class_retry.cause.unwrap_or(PortError::ResourceLimit));
        }
        let payload = size.checked_next_power_of_two().unwrap_or(size);
        let slot_size = slot_size(payload);
        let mut wanted = vec![(port.base_slots, Owner::Base)];
        wanted.extend(port.readers.iter().enumerate().filter_map(|(slot, reader)| match *reader {
            Reader::Admitted { generation, depth, .. } => Some((
                effective_queue(depth, slot_size).saturating_add(MAX_BORROWED_SAMPLES),
                Owner::Reader { slot, generation },
            )),
            _ => None,
        }));
        let (plan, refused) = port.plan(Vec::new(), &wanted, slot_size, payload);
        port.growing_class = refused.is_none();
        (plan, refused, payload)
    };
    release_chunks(shared, &plan.released);
    let (made, failed) =
        if refused.is_none() { make(shared, &plan) } else { (Made::default(), None) };
    #[cfg(test)]
    run_hook(&AFTER_MAKE);
    let mut port = locked(&shared.port);
    port.growing_class = false;
    port.sync(shared);
    if let Some(refused) = refused.or(failed) {
        drop(port);
        // A class is made whole or not at all.
        for (file, _) in &made.chunks {
            crate::chunk::remove(&slot_chunk_path(
                shared.control.directory(),
                shared.port_id,
                file.shape.serial,
            ));
        }
        drop(made);
        let error = refused.error;
        fail(shared, &mut locked(&shared.port), refused, now, Growth::Class);
        return Err(error);
    }
    if made.chunks.len() < plan.chunks.len() {
        // The stream was removed meanwhile: nothing is installed.
        return Err(PortError::Backend(crate::registry::BACKEND_REGISTRY));
    }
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
    // Each admitted subscriber's queue is now the one its new chunk holds: the next push
    // evicts what its ring holds past it, counted, so it never holds more slots than its
    // chunk gives it.
    port.requeue();
    succeed(shared, &mut port, Growth::Class);
    log::info!(target: "hypha/transport",
        "hypha_shm: topic '{}' grew its slots from {previous} to {payload} bytes for a loan of {size}",
        shared.topic);
    Ok(())
}

/// Which tries a growth counts in.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Growth {
    /// The admission of waiting subscribers.
    Admission,
    /// A slot class growth, for a loan.
    Class,
}

/// Record a failed growth: the next try's time, the `STATUS` word, and a warning at the
/// first failure, then once a minute at most with the count held back. The warning names
/// the bytes each waiting subscriber's queue needs.
fn fail(shared: &Shared, port: &mut Port, refused: Refused, now: Option<u64>, growth: Growth) {
    let retry = if growth == Growth::Class { &mut port.class_retry } else { &mut port.retry };
    retry.failed(now, refused.error);
    let wait = retry.next_at.saturating_sub(retry.last_try) / SECOND;
    shared.control.set_status(shared.entry, Some(refused.status));
    let Some(held_back) = shared.growth_warnings.due(now.unwrap_or(u64::MAX)) else { return };
    if growth == Growth::Class {
        port.class_retry.warned = true;
    } else {
        port.retry.warned = true;
    }
    let slot_size = port.slot_size;
    let needs: Vec<String> = port
        .waiting()
        .map(|(slot, _, depth)| {
            let slots = effective_queue(depth, slot_size).saturating_add(MAX_BORROWED_SAMPLES);
            format!("slot {slot}: {} bytes", crate::layout::chunk_bytes(slots, slot_size))
        })
        .collect();
    let what = if growth == Growth::Class {
        "grow its slot class; the loan that needs it fails"
    } else {
        "admit a subscriber"
    };
    log::warn!(target: "hypha/transport",
        "hypha_shm: topic '{}': the publisher cannot {what}: {}: {}. Every subscriber it admitted \
         keeps every frame; {} subscribers wait to be admitted ({}). It tries again in {wait} s \
         ({held_back} warnings held back)",
        shared.topic, refused.status.cause(), refused.reason, needs.len(), needs.join(", "));
}

/// Record a growth that succeeded after failures: one info line when one was warned of.
fn succeed(shared: &Shared, port: &mut Port, growth: Growth) {
    let retry = if growth == Growth::Class { &mut port.class_retry } else { &mut port.retry };
    if retry.failures == 0 {
        return;
    }
    let (failures, warned) = (retry.failures, retry.warned);
    *retry = Retry::default();
    if port.retry.failures == 0 && port.class_retry.failures == 0 {
        shared.control.set_status(shared.entry, None);
    }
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
    #[cfg(test)]
    SHRINK_RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let mut released = Vec::new();
    let mut idle_ranks = Vec::new();
    {
        let mut port = locked(&shared.port);
        // The idle timer of each rank is kept first, so a rank active again starts anew.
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
        if !port.may_shrink() {
            return;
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

/// Shrinks run, a test's count.
#[cfg(test)]
pub(crate) static SHRINK_RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Release the region chunks of `ranks` (`SHM-K6`): under the registry write lock, after the
/// stream's table shows again that no slot of the rank is taken. True when one went.
fn release_regions(shared: &Shared, ranks: &[usize]) -> bool {
    if ranks.is_empty() {
        return false;
    }
    #[cfg(test)]
    run_hook(&BEFORE_REGION_RELEASE);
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

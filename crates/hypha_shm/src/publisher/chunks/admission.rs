//! When a port makes and releases files (`docs/architecture/shm-transport.md` §6.5): the
//! housekeeping of a port at a loan, the graph event and the housekeeping tick (the probe,
//! the release, then the admission of the waiting subscribers whose try is due), and the
//! class growth a loan needs. Files are made under the growth mutex with no port lock held;
//! a unit or a class is placed whole or not at all.

use std::sync::{MutexGuard, TryLockError};

use hypha_core::port::PortError;

use super::{Chunk, Due, Owner, Port, Reader, Retry, SECOND, unit_slots};
use crate::chunk::{ChunkShape, Placement, Prepared, Refused, RegionFile, SlotChunk};
use crate::layout::slot_size;
use crate::locked;
use crate::publisher::Shared;

/// The growth mutex, or `None` while another thread holds it.
fn try_growth(shared: &Shared) -> Option<MutexGuard<'_, ()>> {
    match shared.growth.try_lock() {
        Ok(guard) => Some(guard),
        // COVERAGE: a mutex of `()` is poisoned only by a thread that panics while it holds
        // the growth; no code of the port panics there, and a test that did would fail.
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// The housekeeping of the port, at a loan, the graph event and the housekeeping tick. It
/// runs when a waiting subscriber's try is due, or at most once a second when a file waits
/// for the release or the session's probe is due: the probe (`SHM-K7`), the release of what
/// is free, then the admission of each due subscriber, smallest unit first. A due admission
/// waits for the growth another thread runs: a frame sent meanwhile would miss a subscriber
/// that was in the table before it. With none due it is skipped while another thread grows.
/// A steady source that fails leaves it for the next call.
pub(in crate::publisher) fn housekeep(shared: &Shared) {
    let Ok(now) = shared.session.steady_nanos() else { return };
    let (due, work) = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        (port.has_due(now), port.housekeeping_due(now, shared.session.probe_due(now)))
    };
    if !due && !work {
        return;
    }
    shared.session.probe(now);
    let _growth = match try_growth(shared) {
        Some(guard) => guard,
        None if due => {
            #[cfg(test)]
            GROWTH_WAITS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            locked(&shared.growth)
        }
        None => return,
    };
    // The release runs first: the room it frees is there for the admissions.
    release(shared);
    let due = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        port.due(now)
    };
    for due in due {
        admit(shared, due, now);
    }
}

/// A test's hook: run once on this thread at a seam of a growth.
#[cfg(test)]
type Hook = std::cell::RefCell<Option<Box<dyn FnOnce()>>>;

#[cfg(test)]
thread_local! {
    /// Run once on this thread after a growth made its files and before it installs them.
    pub(crate) static AFTER_MAKE: Hook = std::cell::RefCell::new(None);
}

/// Run the hook in `hook`, once.
#[cfg(test)]
fn run_hook(hook: &'static std::thread::LocalKey<Hook>) {
    if let Some(run) = hook.with(|hook| hook.borrow_mut().take()) {
        run();
    }
}

/// Loans that waited for another thread's growth, a test's count.
#[cfg(test)]
pub(crate) static GROWTH_WAITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Admit `due` (`SHM-K3`): make its region and its chunk, all or none, then install them if
/// it still waits at its generation. A refusal backs its slot off.
fn admit(shared: &Shared, due: Due, now: u64) {
    let planned = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        if port.due_slot(due.slot, now).is_none_or(|still| still.generation != due.generation) {
            return;
        }
        let (slot_size, max_payload) = (port.slot_size, port.max_payload);
        port.shape(&[], due.slots, slot_size, max_payload)
    };
    let made = planned.and_then(|shape| make_unit(shared, due, shape));
    #[cfg(test)]
    run_hook(&AFTER_MAKE);
    match made {
        Ok(None) => {}
        Ok(Some((region, chunk))) => {
            let mut port = locked(&shared.port);
            port.sync(shared);
            if let Some(retry) = port.admit(shared, due, region, chunk) {
                succeed(shared, &retry, &format!("admitted subscriber slot {}", due.slot));
            }
        }
        Err(refused) => fail(shared, &mut locked(&shared.port), refused, now, Some(due.slot)),
    }
}

/// Make the region of `due` and the chunk of `shape`, all or none: both are reserved, then
/// both placed, the chunk first; a refusal of either unlinks both. `None` when the stream is
/// gone.
fn make_unit(
    shared: &Shared,
    due: Due,
    shape: ChunkShape,
) -> Result<Option<(RegionFile, SlotChunk)>, Refused> {
    let stream = shared.control.directory();
    let Some(region) = RegionFile::prepare(stream, shared.port_id, due.slot, due.generation)?
    else {
        return Ok(None);
    };
    let Some(chunk) = SlotChunk::prepare(stream, shared.port_id, shape)? else { return Ok(None) };
    // The chunk is placed first: a subscriber opens its region by name, so a region that a
    // refused chunk rolled back would have been mapped for nothing.
    let mut placement = Placement::default();
    let Some(chunk) = placement.place(chunk)? else { return Ok(None) };
    let Some(region) = placement.place(region)? else { return Ok(None) };
    placement.commit();
    Ok(Some((region, chunk)))
}

/// Grow the slot class when a loan of `size` bytes needs it: slots of the next power of two
/// that fits, in a base chunk of the latch and the loans and a unit chunk of each admitted
/// subscriber's queue at the new size, all or none. Loans and sends of other threads go on
/// in the old class meanwhile, whose chunks then only drain and go at a release once free. A
/// refusal backs every class growth off.
///
/// # Errors
/// The error of a class growth the loan needs and that was refused or is not due again.
pub(in crate::publisher) fn grow_class(shared: &Shared, size: usize) -> Result<(), PortError> {
    if shared.max_payload.is_some() || size <= locked(&shared.port).max_payload {
        return Ok(());
    }
    let now = shared.session.steady_nanos()?;
    let _growth = locked(&shared.growth);
    // The release runs first: the room it frees is there for the class.
    release(shared);
    let planned = {
        let mut port = locked(&shared.port);
        if size <= port.max_payload {
            // COVERAGE: another thread grew the class to this size while this loan waited for
            // the growth mutex; that needs two loans racing for one growth.
            return Ok(());
        }
        port.sync(shared);
        if !port.class_retry.due(now) {
            return Err(port.class_retry.cause.unwrap_or(PortError::ResourceLimit));
        }
        plan_class(&mut port, size)
    };
    let made = planned.and_then(|(payload, plan)| make_class(shared, plan, payload));
    #[cfg(test)]
    run_hook(&AFTER_MAKE);
    match made {
        Ok(Some((payload, made))) => {
            install_class(shared, size, payload, made);
            Ok(())
        }
        // The stream was removed meanwhile: nothing is installed.
        Ok(None) => Err(PortError::Backend(crate::registry::BACKEND_REGISTRY)),
        Err(refused) => {
            let error = refused.error;
            fail(shared, &mut locked(&shared.port), refused, now, None);
            Err(error)
        }
    }
}

/// Who a chunk of a class growth is for: the base with `None`, else an admitted subscriber's
/// slot. The growth mutex keeps any other subscriber from being admitted to it meanwhile.
type For = Option<usize>;

/// A class growth's chunks: the shape of each and who it is for.
type ClassPlan = Vec<(ChunkShape, For)>;

/// The payload of the class a loan of `size` bytes needs and the chunks of its base and of
/// each admitted subscriber.
fn plan_class(port: &mut Port, size: usize) -> Result<(usize, ClassPlan), Refused> {
    let payload = size.checked_next_power_of_two().unwrap_or(size);
    let slot_size = slot_size(payload);
    let mut wanted = vec![(port.base_slots, None)];
    wanted.extend(port.readers.iter().enumerate().filter_map(|(slot, reader)| match reader {
        Reader::Admitted { depth, .. } => Some((unit_slots(*depth, slot_size), Some(slot))),
        _ => None,
    }));
    let mut taken = Vec::with_capacity(wanted.len());
    let mut plan = Vec::with_capacity(wanted.len());
    for (slots, owner) in wanted {
        let shape = port.shape(&taken, slots, slot_size, payload)?;
        taken.push((shape.base, slots));
        plan.push((shape, owner));
    }
    Ok((payload, plan))
}

/// The chunks of a class growth made, each with who it is for.
type ClassMade = Vec<(SlotChunk, For)>;

/// Make every chunk of `plan`, all or none: each is reserved, then each placed. `None` when
/// the stream is gone.
fn make_class(
    shared: &Shared,
    plan: ClassPlan,
    payload: usize,
) -> Result<Option<(usize, ClassMade)>, Refused> {
    let stream = shared.control.directory();
    let mut prepared: Vec<(Prepared<SlotChunk>, For)> = Vec::with_capacity(plan.len());
    for (shape, owner) in plan {
        let Some(chunk) = SlotChunk::prepare(stream, shared.port_id, shape)? else {
            return Ok(None);
        };
        prepared.push((chunk, owner));
    }
    let mut placement = Placement::default();
    let mut made = Vec::with_capacity(prepared.len());
    for (chunk, owner) in prepared {
        let Some(chunk) = placement.place(chunk)? else { return Ok(None) };
        made.push((chunk, owner));
    }
    placement.commit();
    Ok(Some((payload, made)))
}

/// Install a class growth made for a loan of `size`: the old class's chunks lose their
/// owners and only drain; each admitted subscriber takes its new chunk and its queue in it.
fn install_class(shared: &Shared, size: usize, payload: usize, made: ClassMade) {
    let mut port = locked(&shared.port);
    port.sync(shared);
    for chunk in &mut port.chunks {
        chunk.owner = Owner::Unowned;
    }
    let previous = port.max_payload;
    port.slot_size = slot_size(payload);
    port.max_payload = payload;
    for (file, owner) in made {
        let owner = match owner {
            None => Owner::Base,
            Some(slot) => match port.readers.get(slot) {
                Some(Reader::Admitted { .. }) => Owner::Reader(slot),
                _ => Owner::Unowned,
            },
        };
        port.install(file, owner);
    }
    // Each admitted subscriber's queue is now the one its new chunk holds: the next push
    // evicts what its ring holds past it, counted.
    port.requeue();
    let retry = std::mem::take(&mut port.class_retry);
    drop(port);
    succeed(shared, &retry, "grew its slot class");
    log::info!(target: "hypha/transport",
        "hypha_shm: topic '{}' grew its slots from {previous} to {payload} bytes for a loan of {size}",
        shared.topic);
}

/// Record a refused growth of waiting slot `slot`, or of the class with `None`: the next
/// try's time, and a warning at the first refusal, then once a minute at most with the count
/// held back.
fn fail(shared: &Shared, port: &mut Port, refused: Refused, now: u64, slot: Option<usize>) {
    let Some(retry) = (match slot {
        Some(slot) => port.retry_of(slot),
        None => Some(&mut port.class_retry),
    }) else {
        // COVERAGE: the slot left while its unit was made, and another thread synced the port
        // before this failure; one thread cannot stage that. Nobody is left to back off.
        return;
    };
    retry.failed(now, refused.error);
    let wait = retry.next_at.saturating_sub(retry.last_try) / SECOND;
    let Some(held_back) = shared.growth_warnings.due(now) else { return };
    retry.warned = true;
    let Some(slot) = slot else {
        log::warn!(target: "hypha/transport",
            "hypha_shm: topic '{}': the publisher cannot grow its slot class: {}; loans above {} \
             bytes fail until it grows. It tries again in {wait} s ({held_back} warnings held back)",
            shared.topic, refused.reason, port.max_payload);
        return;
    };
    let slot_size = port.slot_size;
    let needs: Vec<String> = (0..super::HOLDERS)
        .filter_map(|other| match port.readers.get(other) {
            Some(Reader::Waiting { depth, .. }) => Some(format!(
                "slot {other}: {} bytes",
                crate::layout::chunk_bytes(unit_slots(*depth, slot_size), slot_size)
            )),
            _ => None,
        })
        .collect();
    log::warn!(target: "hypha/transport",
        "hypha_shm: topic '{}': the publisher cannot admit subscriber slot {slot}: {}. Every \
         subscriber it admitted keeps every frame; {} subscribers wait to be admitted ({}). It \
         tries slot {slot} again in {wait} s ({held_back} warnings held back)",
        shared.topic, refused.reason, needs.len(), needs.join(", "));
}

/// Record a growth that succeeded, whose tries were `retry`: one info line when a refusal
/// of it was warned of.
fn succeed(shared: &Shared, retry: &Retry, what: &str) {
    if retry.warned {
        log::info!(target: "hypha/transport",
            "hypha_shm: topic '{}': the publisher {what} after {} refused tries",
            shared.topic, retry.failures);
    }
}

/// Release runs, a test's count.
#[cfg(test)]
pub(crate) static SHRINK_RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Release every departed region and each unowned chunk that is free (§6.5 Release): unlink
/// each file with no port lock held, then bump `CHUNKS` (`SHM-K4`). The caller holds the
/// growth mutex.
fn release(shared: &Shared) {
    #[cfg(test)]
    SHRINK_RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (chunks, regions): (Vec<Chunk>, Vec<RegionFile>) = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        port.releasable()
    };
    let stream = shared.control.directory();
    for chunk in &chunks {
        crate::chunk::remove(&crate::chunk::slot_chunk_path(
            stream,
            shared.port_id,
            chunk.serial(),
        ));
    }
    for region in &regions {
        crate::chunk::remove(&region.path(stream, shared.port_id));
    }
    let any = !chunks.is_empty() || !regions.is_empty();
    drop((chunks, regions));
    if any {
        shared.control.bump_chunks();
    }
}

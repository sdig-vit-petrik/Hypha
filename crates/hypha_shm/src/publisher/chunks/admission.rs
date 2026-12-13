//! When a port makes and releases files (`docs/architecture/shm-transport.md` §6.5): the
//! admission of the waiting subscribers whose try is due and the class growth, at a loan,
//! the graph event and the housekeeping tick; the release and the probe of the admitted
//! subscribers' nodes at the graph event and the tick. Files are made under the growth
//! mutex with no port lock held; a unit or a class is placed whole or not at all.

use std::sync::{MutexGuard, TryLockError};

use hypha_core::port::PortError;

use super::{Chunk, Due, Owner, Port, Reader, Retry, SECOND, unit_slots};
use crate::chunk::{
    ChunkShape, Placement, Prepared, RESERVE_TRIES_TICK, Refused, RegionFile, SlotChunk, reserve,
};
use crate::layout::{GrowthStatus, slot_size};
use crate::locked;
use crate::publisher::Shared;
use crate::registry::{Access, Liveness, Registry};

/// The growth mutex, or `None` while another thread holds it.
fn try_growth(shared: &Shared) -> Option<MutexGuard<'_, ()>> {
    match shared.growth.try_lock() {
        Ok(guard) => Some(guard),
        Err(TryLockError::Poisoned(poisoned)) => Some(poisoned.into_inner()),
        Err(TryLockError::WouldBlock) => None,
    }
}

/// Before a loan of `size` bytes: grow the slot class when the loan needs it, then admit
/// the subscribers whose try is due. A due admission makes the loan wait for the growth
/// another thread runs: a frame sent meanwhile would miss a subscriber that was in the
/// table before it. At most once a second of steady time, when something may go, the loan
/// also probes and releases as the tick does, without waiting for the registry or another
/// thread's growth: a publisher whose node runs no `WaitSet` tends its port too.
///
/// # Errors
/// The error of a class growth the loan needs and that was refused or is not due again.
pub(in crate::publisher) fn prepare_loan(shared: &Shared, size: usize) -> Result<(), PortError> {
    let now = shared.now();
    let (class, due, housekeep) = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        (size > port.max_payload, port.has_due_at_loan(now), port.housekeeping_due(now))
    };
    if class {
        grow_class(shared, size)?;
    }
    if housekeep {
        probe(shared, now);
    }
    let run = if housekeep { Run::Tick } else { Run::Loan };
    if due {
        grow(shared, Wait::Yes, run);
    } else if housekeep {
        grow(shared, Wait::No, run);
    }
    Ok(())
}

/// The graph event and the housekeeping tick: probe the admitted subscribers' nodes, admit
/// the subscribers whose try is due and release what the release rule lets go, so an idle
/// publisher tends its port.
pub(in crate::publisher) fn tend(shared: &Shared) {
    let now = shared.now();
    probe(shared, now);
    let due = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        port.has_due(now)
    };
    grow(shared, if due { Wait::Yes } else { Wait::No }, Run::Tick);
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

/// Whether a growth waits for one that another thread runs.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::publisher) enum Wait {
    /// Wait: a subscriber's admission is due.
    Yes,
    /// Skip: the other thread admits, releases and probes too.
    No,
}

/// What runs besides the admission.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(in crate::publisher) enum Run {
    /// A loan: the admission alone.
    Loan,
    /// The graph event or the tick: the release and the probe too.
    Tick,
}

/// Loans that waited for another thread's growth, a test's count.
/// A test's entry to [`grow_class`], as a loan of `size` bytes that found the class too small.
#[cfg(test)]
pub(in crate::publisher) fn grow_class_for(shared: &Shared, size: usize) -> Result<(), PortError> {
    grow_class(shared, size)
}

#[cfg(test)]
pub(crate) static GROWTH_WAITS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Admit each waiting subscriber whose try is due, smallest unit first, each on its own;
/// at [`Run::Tick`] probe the admitted subscribers' nodes first and release after. With
/// [`Wait::No`] it is skipped while another thread grows.
pub(in crate::publisher) fn grow(shared: &Shared, wait: Wait, run: Run) {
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
    let due = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        port.due(now)
    };
    // A loan tries the reservation lock once and never waits for it; the admissions of a tick
    // or a graph event share one budget of tries.
    let mut tries = if run == Run::Tick { RESERVE_TRIES_TICK } else { 0 };
    for due in due {
        if admit(shared, due, now, &mut tries) == Flow::Busy {
            // The slots stay due: the next loan after a short delay, the tick or the graph
            // event tries again.
            busy(shared, &mut locked(&shared.port), now);
            break;
        }
    }
    if run == Run::Tick {
        release(shared, false, None);
    }
}

/// True for a refusal that a release of cached files may lift: not a backend error. A
/// reservation lock another node held never comes here: it is no refused try.
const fn yields(refused: &Refused) -> bool {
    !matches!(refused.status, GrowthStatus::Backend)
}

/// Whether the admissions go on.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Flow {
    Next,
    /// Another node held the reservation lock past the tries: no admission goes on now.
    Busy,
}

/// Record that another node held the reservation lock: `STATUS` names it and a line says
/// so, at most once a minute; nothing counts as a refused try, so nothing backs off or is
/// parked, and a loan tries the lock again after [`super::BUSY_DELAY_NANOS`].
fn busy(shared: &Shared, port: &mut Port, now: Option<u64>) {
    port.reserve_busy(now);
    shared.control.set_status(shared.entry, Some(GrowthStatus::Busy));
    if let Some(held_back) = shared.busy_warnings.due(now.unwrap_or(u64::MAX)) {
        log::info!(target: "hypha/transport",
            "hypha_shm: topic '{}': {}; no subscriber is refused for it ({held_back} lines held \
             back)", shared.topic, GrowthStatus::Busy.cause());
    }
}

/// Admit `due` (`SHM-K3`): make its region and, unless it adopts an unowned chunk of its
/// size, its chunk, all or none, under the reservation lock taken with `tries`, then install
/// them if it still waits at its generation. A refusal that a release may lift releases under
/// pressure and tries once more. [`Flow::Busy`] when another node held the lock: the slot
/// stays due, with no refused try.
fn admit(shared: &Shared, due: Due, now: Option<u64>, tries: &mut u32) -> Flow {
    for attempt in 0..2 {
        let (planned, adopted) = {
            let mut port = locked(&shared.port);
            port.sync(shared);
            if port.due_slot(due.slot, now).is_none_or(|still| still.generation != due.generation) {
                return Flow::Next;
            }
            let (slot_size, max_payload) = (port.slot_size, port.max_payload);
            match port.adoptable(due.slots) {
                Some(at) => (Ok(None), port.serial_at(at)),
                None => (port.shape(&[], due.slots, slot_size, max_payload).map(Some), None),
            }
        };
        let made = planned.and_then(|shape| make_unit(shared, due, shape, tries));
        #[cfg(test)]
        run_hook(&AFTER_MAKE);
        let refused = match made {
            Ok(None) => return Flow::Next,
            Ok(Some((region, chunk))) => {
                let mut port = locked(&shared.port);
                port.sync(shared);
                if let Some(retry) = port.admit(shared, due, region, chunk) {
                    let what = format!("admitted subscriber slot {}", due.slot);
                    succeed(shared, &port, &retry, &what);
                }
                return Flow::Next;
            }
            Err(refused) if refused.status == GrowthStatus::Busy => return Flow::Busy,
            Err(refused) => refused,
        };
        // The chunk this admission adopts is kept out of the release it asks for.
        if attempt == 0 && yields(&refused) && release(shared, true, adopted) {
            continue;
        }
        let mut port = locked(&shared.port);
        fail(shared, &mut port, refused, now, Some(due.slot));
        return Flow::Next;
    }
    Flow::Next
}

/// Make the region of `due` and the chunk of `shape`, if any, all or none: both are
/// reserved under one hold of the reservation lock (taken with `tries`), then both placed,
/// the chunk first; a refusal of either unlinks both. `None` when the stream is gone.
fn make_unit(
    shared: &Shared,
    due: Due,
    shape: Option<ChunkShape>,
    tries: &mut u32,
) -> Result<Option<(RegionFile, Option<SlotChunk>)>, Refused> {
    let stream = shared.control.directory();
    let Some(held) = reserve(stream, tries)? else { return Ok(None) };
    let Some(region) =
        RegionFile::prepare(stream, shared.port_id, due.slot, due.generation, &held)?
    else {
        return Ok(None);
    };
    let chunk = match shape {
        Some(shape) => match SlotChunk::prepare(stream, shared.port_id, shape, &held)? {
            Some(chunk) => Some(chunk),
            None => return Ok(None),
        },
        None => None,
    };
    drop(held);
    // The chunk is placed first: a subscriber opens its region by name, so a region that a
    // refused chunk rolled back would have been mapped for nothing.
    let mut placement = Placement::default();
    let chunk = match chunk {
        Some(chunk) => match placement.place(chunk)? {
            Some(chunk) => Some(chunk),
            None => return Ok(None),
        },
        None => None,
    };
    let Some(region) = placement.place(region)? else { return Ok(None) };
    placement.commit();
    Ok(Some((region, chunk)))
}

/// Grow the slot class for a loan of `size` bytes: slots of the next power of two that fits,
/// in a base chunk of the latch and the loans and a unit chunk of each admitted subscriber's
/// queue at the new size, all or none. Loans and sends of other threads go on in the old
/// class meanwhile, whose chunks then only drain.
fn grow_class(shared: &Shared, size: usize) -> Result<(), PortError> {
    if shared.max_payload.is_some() {
        return Ok(());
    }
    let _growth = locked(&shared.growth);
    let now = shared.now();
    let payload = size.checked_next_power_of_two().unwrap_or(size);
    for attempt in 0..2 {
        let planned = {
            let mut port = locked(&shared.port);
            if size <= port.max_payload {
                return Ok(());
            }
            port.sync(shared);
            if port.never_class.is_some_and(|never| payload >= never) {
                return Err(PortError::ResourceLimit);
            }
            if !port.class_retry.due(now) {
                return Err(port.class_retry.cause.unwrap_or(PortError::ResourceLimit));
            }
            plan_class(&mut port, size)
        };
        let made = planned.and_then(|(payload, plan)| make_class(shared, plan, payload));
        #[cfg(test)]
        run_hook(&AFTER_MAKE);
        let refused = match made {
            Ok(Some((payload, made))) => {
                install_class(shared, size, payload, made, now);
                return Ok(());
            }
            // The stream was removed meanwhile: nothing is installed.
            Ok(None) => return Err(PortError::Backend(crate::registry::BACKEND_REGISTRY)),
            // Another node reserves: this loan fails, retryable, and the next tries again at
            // once, with no back-off.
            Err(refused) if refused.status == GrowthStatus::Busy => {
                busy(shared, &mut locked(&shared.port), now);
                return Err(refused.error);
            }
            Err(refused) => refused,
        };
        if attempt == 0 && yields(&refused) && release(shared, true, None) {
            continue;
        }
        let error = refused.error;
        let mut port = locked(&shared.port);
        if refused.never {
            port.never_class = Some(payload);
        }
        fail(shared, &mut port, refused, now, None);
        return Err(error);
    }
    Err(PortError::ResourceLimit)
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

/// Make every chunk of `plan`, all or none, under one hold of the reservation lock, tried
/// once: a class growth runs at a loan, which never waits for it. `None` when the stream is
/// gone.
fn make_class(
    shared: &Shared,
    plan: ClassPlan,
    payload: usize,
) -> Result<Option<(usize, ClassMade)>, Refused> {
    let stream = shared.control.directory();
    let Some(held) = reserve(stream, &mut 0)? else { return Ok(None) };
    let mut prepared: Vec<(Prepared<SlotChunk>, For)> = Vec::new();
    for (shape, owner) in plan {
        let Some(chunk) = SlotChunk::prepare(stream, shared.port_id, shape, &held)? else {
            return Ok(None);
        };
        prepared.push((chunk, owner));
    }
    drop(held);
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
fn install_class(shared: &Shared, size: usize, payload: usize, made: ClassMade, now: Option<u64>) {
    let mut port = locked(&shared.port);
    port.sync(shared);
    for chunk in &mut port.chunks {
        if !matches!(chunk.owner, Owner::Unowned(_)) {
            chunk.owner = Owner::Unowned(now);
        }
    }
    let previous = port.max_payload;
    port.slot_size = slot_size(payload);
    port.max_payload = payload;
    for (file, owner) in made {
        let owner = match owner {
            None => Owner::Base,
            Some(slot) => match port.readers.get(slot) {
                Some(Reader::Admitted { .. }) => Owner::Reader(slot),
                _ => Owner::Unowned(now),
            },
        };
        port.install(file, owner);
    }
    // Each admitted subscriber's queue is now the one its new chunk holds: the next push
    // evicts what its ring holds past it, counted.
    port.requeue();
    let retry = std::mem::take(&mut port.class_retry);
    succeed(shared, &port, &retry, "grew its slot class");
    log::info!(target: "hypha/transport",
        "hypha_shm: topic '{}' grew its slots from {previous} to {payload} bytes for a loan of {size}",
        shared.topic);
}

/// Record a refused growth of waiting slot `slot`, or of the class with `None`: the next
/// try's time, the `STATUS` word, and a warning at the first refusal of its kind, then once
/// a minute at most with the count held back.
fn fail(shared: &Shared, port: &mut Port, refused: Refused, now: Option<u64>, slot: Option<usize>) {
    let Some(retry) = (match slot {
        Some(slot) => port.retry_of(slot),
        None => Some(&mut port.class_retry),
    }) else {
        return;
    };
    // A class that can never fit refuses the loans of its size and larger alone
    // (`never_class`): the smaller ones keep their tries.
    if slot.is_some() || !refused.never {
        retry.failed(now, refused.error);
        retry.parked = refused.never;
    }
    let wait = if refused.never {
        "when a subscriber joins or leaves".to_owned()
    } else {
        format!("in {} s", retry.next_at.saturating_sub(retry.last_try) / SECOND)
    };
    shared.control.set_status(shared.entry, Some(refused.status));
    let throttle = if slot.is_some() { &shared.growth_warnings } else { &shared.class_warnings };
    // A refusal that can never fit is tried again only at a change of the table: each warns.
    let held_back = if refused.never { Some(0) } else { throttle.due(now.unwrap_or(u64::MAX)) };
    let Some(held_back) = held_back else { return };
    retry.warned = true;
    let cause = refused.status.cause();
    let Some(slot) = slot else {
        log::warn!(target: "hypha/transport",
            "hypha_shm: topic '{}': the publisher cannot grow its slot class: {cause}: {}; loans \
             above {} bytes fail until it grows. It tries again {wait} ({held_back} warnings held \
             back)",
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
        "hypha_shm: topic '{}': the publisher cannot admit subscriber slot {slot}: {cause}: {}. \
         Every subscriber it admitted keeps every frame; {} subscribers wait to be admitted ({}). \
         It tries slot {slot} again {wait} ({held_back} warnings held back)",
        shared.topic, refused.reason, needs.len(), needs.join(", "));
}

/// Record a growth that succeeded, whose tries were `retry`: one info line when a refusal
/// of it was warned of; `STATUS` cleared once no try is refused.
fn succeed(shared: &Shared, port: &Port, retry: &Retry, what: &str) {
    if !port.refusing() {
        shared.control.set_status(shared.entry, None);
    }
    if retry.warned {
        log::info!(target: "hypha/transport",
            "hypha_shm: topic '{}': the publisher {what} after {} refused tries",
            shared.topic, retry.failures);
    }
}

/// Release runs, a test's count.
#[cfg(test)]
pub(crate) static SHRINK_RUNS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

/// Release what the release rule lets go (§6.5 Release), or under `pressure` every free
/// unowned chunk but the one of serial `keep`: unlink each file with no port lock held, then
/// bump `CHUNKS` (`SHM-K4`). True when a file went. The caller holds the growth mutex.
fn release(shared: &Shared, pressure: bool, keep: Option<u64>) -> bool {
    #[cfg(test)]
    SHRINK_RUNS.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let (chunks, regions): (Vec<Chunk>, Vec<RegionFile>) = {
        let mut port = locked(&shared.port);
        port.sync(shared);
        port.releasable(shared.now(), pressure, keep)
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
    any
}

/// Probe the nodes of the admitted subscribers every 5 s of steady time (`SHM-K7`): a dead
/// one's entries are freed under the registry write lock, as a reclaim does, and the next
/// `sync` sees it leave. It holds neither the growth mutex nor the port lock, and it never
/// waits for the registry: while another holder has it, the probe is due again at the next
/// call.
fn probe(shared: &Shared, now: Option<u64>) {
    let Some(now) = now else { return };
    let nodes = locked(&shared.port).probe_due(now);
    let directory = shared.session.directory();
    if nodes.iter().all(|node| crate::registry::probe(directory, *node) != Liveness::Dead) {
        return;
    }
    match Registry::try_lock(directory, Access::Write) {
        Ok(Some(registry)) => shared.control.reclaim_dead(&registry),
        Ok(None) => locked(&shared.port).probe_again(),
        Err(_) => {}
    }
}

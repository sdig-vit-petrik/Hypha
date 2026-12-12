//! The replacement of a publisher's port (`docs/architecture/shm-transport.md` §6.5).
//!
//! A port is replaced at a loan by one sized to what its subscribers need now: when a loan
//! does not fit its slots, its subscribers need more slots or regions, or they need a
//! quarter of what it holds ([`SHRINK_FACTOR`]). The replacement takes the slots needed and
//! the regions in use rounded up to [`REGION_STEP`], in one step. The old port is retired
//! until its rings drain, and a publisher keeps one retired port at most: a replacement
//! first removes the one left, drained or not, so a publisher holds two table entries at
//! most and the table of a stream never refuses a growth or a new publisher.
//!
//! A replacement that fails never stops a send that fits the current port: the current port
//! keeps serving the subscribers it holds, one it cannot hold waits, a warning goes out once
//! a second at most, and the replacement is tried again after 1, 2, 4 … up to
//! [`MAX_BACKOFF`] loans that want it.

use std::sync::Arc;

use hypha_core::port::PortError;
use hypha_core::port::qos::{DEFAULT_QUEUE, effective_queue, pool_samples_for};

use super::{Needs, Port, PortContext, PortSync, Shared};
use crate::layout::{PortState, slot_size};
use crate::locked;
use crate::registry::{Access, BACKEND_REGISTRY, Registry};
use crate::segment::segment_path;

/// The steady nanoseconds between two warnings of a failed replacement of one publisher.
pub(super) const WARNING_INTERVAL_NANOS: u64 = 1_000_000_000;

/// A port holding this many times the slots or the regions its subscribers need is
/// replaced by a smaller one. A port grows to what is needed, so a size between the need
/// and four times it stays: subscribers that come and go do not replace it each time.
pub(super) const SHRINK_FACTOR: usize = 4;

/// The subscriber regions of a replacement are a multiple of this: subscribers that join
/// one after another replace the port once in four.
const REGION_STEP: usize = 4;

/// The most loans a publisher lets pass between two tries of a replacement that failed.
pub(super) const MAX_BACKOFF: u32 = 1024;

/// The backoff of a publisher's failed replacements: loans to let pass before the next
/// try, doubling from 1 to [`MAX_BACKOFF`] with each failure. A host clock is read only to
/// throttle the warning, never at a loan that finds the port it needs.
#[derive(Debug, Default)]
pub(super) struct Backoff {
    /// Loans that want a replacement to let pass before the next try.
    wait: u32,
    /// The wait set by the last failure; 0 after a success.
    interval: u32,
    /// The error of the last failure, for a loan the current port cannot hold.
    cause: Option<PortError>,
}

impl Backoff {
    /// True when a replacement is tried at this loan; else the loan is counted.
    fn due(&mut self) -> bool {
        let due = self.wait == 0;
        self.wait = self.wait.saturating_sub(1);
        due
    }

    /// Record a failure: the loans to let pass before the next try.
    fn failed(&mut self, cause: PortError) -> u32 {
        self.interval = self.interval.saturating_mul(2).clamp(1, MAX_BACKOFF);
        self.wait = self.interval;
        self.cause = Some(cause);
        self.interval
    }
}

/// The slots and the subscriber regions of a port of slots of `slot_size` bytes for
/// subscribers that need `needs`: the slots needed, and at least those of one subscriber of
/// the default queue, as a first port; the regions rounded up to [`REGION_STEP`], at most
/// the stream's subscriber slots.
pub(super) fn target(shared: &Shared, needs: Needs, slot_size: usize) -> (usize, usize) {
    let floor = pool_samples_for([effective_queue(DEFAULT_QUEUE, slot_size)], shared.max_loans);
    let regions = needs
        .regions
        .max(1)
        .div_ceil(REGION_STEP)
        .saturating_mul(REGION_STEP)
        .min(shared.control.subscriber_slots());
    (needs.slots.max(floor), regions)
}

/// Replace the current port of `shared` for a loan of `size` bytes, unless another thread
/// did meanwhile. The segment is reserved with no lock; the registry lock covers the
/// removal of the retired port, the new port's id, entry and name. Loans of other threads
/// go on with the current port meanwhile.
///
/// # Errors
/// The error of a failed replacement when `size` does not fit the current port's slots;
/// a loan that fits them gets the current port.
pub(super) fn replace(shared: &Shared, size: usize) -> Result<Arc<Port>, PortError> {
    let mut backoff = locked(&shared.growth);
    let current = Arc::clone(&locked(&shared.ports).current);
    let fits = size <= current.max_payload();
    let needs = current.needs(shared, current.slot_size());
    if fits && needs.fit(shared, &current) {
        // Another thread replaced the port while this one waited.
        return Ok(current);
    }
    if !backoff.due() {
        return if fits {
            Ok(current)
        } else {
            Err(backoff.cause.unwrap_or(PortError::ResourceLimit))
        };
    }
    let payload =
        if fits { current.max_payload() } else { size.checked_next_power_of_two().unwrap_or(size) };
    let needs = if fits { needs } else { current.needs(shared, slot_size(payload)) };
    let shape = target(shared, needs, slot_size(payload));
    match build(shared, &current, payload, shape) {
        Ok(port) => {
            *backoff = Backoff::default();
            if fits {
                log::debug!(target: "hypha/transport",
                    "hypha_shm: topic '{}' replaced its port of {} slots and {} subscriber regions \
                     with one of {} slots and {} regions for its subscribers",
                    shared.topic, current.slots(), current.regions(), shape.0, shape.1);
            } else {
                log::info!(target: "hypha/transport",
                    "hypha_shm: topic '{}' grew its slots to {payload} bytes for a loan of {size}",
                    shared.topic);
            }
            Ok(port)
        }
        Err((cause, reason)) => {
            let interval = backoff.failed(cause);
            drop(backoff);
            warn_failed(shared, &current, (payload, shape), (fits, size), (&reason, interval));
            if fits { Ok(current) } else { Err(cause) }
        }
    }
}

/// Warn, once a second at most, that the port of `shared` could not be replaced by one of
/// `payload`-byte slots and `shape`.
fn warn_failed(
    shared: &Shared,
    current: &Port,
    (payload, (slots, regions)): (usize, (usize, usize)),
    (fits, size): (bool, usize),
    (reason, interval): (&str, u32),
) {
    let now = shared.session.steady_nanos().unwrap_or(u64::MAX);
    let Some(held_back) = shared.growth_warnings.due(now) else { return };
    let outcome = if fits {
        "the current port keeps serving the subscribers it holds, and a subscriber it cannot \
         hold waits"
            .to_owned()
    } else {
        format!("a loan of {size} bytes, more than its slots hold, is refused")
    };
    log::warn!(target: "hypha/transport",
        "hypha_shm: topic '{}': cannot replace its port of {} slots of {} bytes and {} subscriber \
         regions with one of {slots} slots of {payload} bytes and {regions} regions: {reason}; \
         {outcome}. It tries again after {interval} loans ({held_back} warnings held back)",
        shared.topic, current.slots(), current.max_payload(), current.regions());
}

/// Prepare, then place a port of `payload`-byte slots and `shape` in place of `current`,
/// and retire `current`. The retired port left from before is removed first, under the
/// same lock: a subscriber that has it mapped keeps reading it (SHM-D1); one that has not
/// misses what it queued, which its next frame shows as a sequence gap (#761).
fn build(
    shared: &Shared,
    current: &Arc<Port>,
    payload: usize,
    shape: (usize, usize),
) -> Result<Arc<Port>, (PortError, String)> {
    let context =
        PortContext { session: &shared.session, control: &shared.control, topic: &shared.topic };
    if shape.0 > current.slots() || payload > current.max_payload() {
        crate::shm_capacity::check(&shared.topic, shape.0, payload);
    }
    let gone = || (PortError::Backend(BACKEND_REGISTRY), "its stream was removed".to_owned());
    let prepared = match Port::prepare(&context, payload, shape) {
        Ok(Some(prepared)) => prepared,
        Ok(None) => return Err(gone()),
        Err(refused) => return Err((refused.error, refused.reason)),
    };
    let registry = Registry::lock(shared.session.directory(), Access::Write)
        .map_err(|cause| (cause, "the registry cannot be locked".to_owned()))?;
    let evicted = std::mem::take(&mut locked(&shared.ports).retired);
    let queued =
        evicted.iter().map(|port| remove(shared, &registry, port)).fold(0, u64::saturating_add);
    if queued > 0 {
        log::warn!(target: "hypha/transport",
            "hypha_shm: topic '{}': a retired port was removed before its subscribers drained it; \
             the {queued} samples it queued reach only a subscriber that had mapped it, and the \
             others count them as a sequence gap", shared.topic);
    }
    let grown = match Port::place(prepared, &registry, &context, Some(shared.publisher_id)) {
        Ok(Some(port)) => Arc::new(port),
        Ok(None) => return Err(gone()),
        Err(cause) => return Err((cause, "the publisher table has no free entry".to_owned())),
    };
    shared.control.set_publisher_state(&registry, current.entry, PortState::Retired);
    drop(registry);
    let mut ports = locked(&shared.ports);
    let old = std::mem::replace(&mut ports.current, Arc::clone(&grown));
    old.retire_into(shared, &grown);
    ports.retired.push(old);
    Ok(grown)
}

/// Free `port`'s table entry and unlink its segment, under `registry`: the samples it still
/// queued for current subscribers. A subscriber's mapping and its held samples stay valid
/// (SHM-D1); what the port queued reaches only the subscribers that mapped it.
fn remove(shared: &Shared, registry: &Registry, port: &Port) -> u64 {
    let queued: u64 = (0..port.regions())
        .filter_map(|index| {
            let ring = port.segment.ring(index)?;
            let entry = shared.control.subscriber(index)?;
            let held = ring.held();
            #[cfg(test)]
            record(shared, port, index, &ring);
            (entry.generation == ring.generation()).then_some(held)
        })
        .fold(0, u64::saturating_add);
    shared.control.set_publisher_state(registry, port.entry, PortState::Free);
    crate::registry::step();
    let _ = std::fs::remove_file(segment_path(shared.control.directory(), port.id));
    queued
}

/// Keep the evictions and the entries left in `ring` of `port`, a test's ledger of every
/// frame once the port is gone.
#[cfg(test)]
fn record(shared: &Shared, port: &Port, index: usize, ring: &crate::ring::Ring<'_>) {
    let generation = ring.generation();
    let mut removed = locked(&shared.removed_drops);
    let drops = removed.entry((index, generation)).or_default();
    *drops = drops.saturating_add(ring.drops());
    let held = ring.held();
    if held > 0 {
        locked(&shared.stranded).push((port.id, index, generation, held));
    }
}

impl Port {
    /// Retire this port into its replacement `grown`: stops new deliveries on `self`,
    /// transfers any latched sample to `grown` without duplicating it to existing subscribers
    /// (#760), and drops `self`'s latch bit so `self` can drain and detach.
    fn retire_into(&self, shared: &Shared, grown: &Self) {
        let mut old_sync = locked(&self.sync);
        old_sync.retired = true;
        if shared.latched {
            // Ensure every subscriber already present receives any latched frame on `self`.
            self.sync_subscribers(shared, &mut old_sync);
        }
        let Some(latched_slot) = old_sync.latched.take() else { return };
        if shared.latched {
            // The slots this port served had the latched frame; the others get it anew.
            let synced_generations: Vec<u64> = (0..old_sync.depths.len())
                .map(|index| {
                    let served = old_sync.served.get(index) == Some(&true);
                    self.segment.ring(index).filter(|_| served).map_or(0, |ring| ring.generation())
                })
                .collect();
            grown.adopt_latched(shared, self, latched_slot, &old_sync, &synced_generations);
        }
        if let Some(masks) = self.segment.masks() {
            masks.unlatch(latched_slot);
        }
    }

    /// Copy the sealed latched frame in `old_slot` of `old` into a slot on `self`, pre-seeding
    /// subscriber ring generations already served by `old` so existing subscribers do not get a
    /// duplicate while late joiners still receive the latched frame (#760).
    fn adopt_latched(
        &self,
        shared: &Shared,
        old: &Self,
        old_slot: usize,
        old_sync: &PortSync,
        synced_generations: &[u64],
    ) {
        let Some(masks) = self.segment.masks() else { return };
        let mut sync = locked(&self.sync);
        // The epoch stays unread: the first sync below compares every slot's generation, so
        // a subscriber the old port had no region for gets the latched frame too.
        sync.depths.clone_from(&old_sync.depths);
        for (index, &generation) in synced_generations.iter().enumerate() {
            if generation != 0
                && let Some(ring) = self.segment.ring(index)
            {
                ring.reset(generation);
                if let Some(served) = sync.served.get_mut(index) {
                    *served = true;
                }
            }
        }
        if !masks.claim(0) {
            return;
        }
        if !sync.reserved.first().copied().unwrap_or(false) {
            if let Err(cause) = self.segment.reserve_slot(0) {
                masks.unloan(0);
                log::warn!(target: "hypha/transport",
                    "hypha_shm: topic '{}': cannot reserve slot to carry latched sample across growth: {cause}",
                    shared.topic);
                return;
            }
            if let Some(reserved) = sync.reserved.first_mut() {
                *reserved = true;
            }
        }
        let Some(mut view) = self.pool.slot_mut(0) else {
            masks.unloan(0);
            return;
        };
        let copied = old.segment.copy_slot_frame(old_slot, view.as_mut_bytes()).is_some();
        drop(view);
        if copied {
            masks.hand_over(0, [], true);
            sync.latched = Some(0);
            // Any subscriber whose ring the old port did not serve gets the latched replay now.
            self.sync_subscribers(shared, &mut sync);
        } else {
            masks.unloan(0);
        }
    }
}

/// Remove `ports` from the table and their segments from the stream, under the registry.
pub(super) fn remove_ports(shared: &Shared, ports: &[Arc<Port>]) {
    let Ok(registry) = Registry::lock(shared.session.directory(), Access::Write) else {
        log::warn!(target: "hypha/transport",
            "hypha_shm: the ports of topic '{}' stay until `hypha clean`: the registry is locked", shared.topic);
        return;
    };
    for port in ports {
        remove(shared, &registry, port);
    }
    if !shared.control.has_ports() {
        crate::registry::step();
        let _ = std::fs::remove_dir_all(shared.control.directory());
    }
}

//! Wake-ups and the domain graph event (`docs/architecture/shm-transport.md` §7).
//!
//! Every `WaitSet` and `GraphWatch` of a domain shares one fixed-size shared-memory bell
//! table at `<domain>/bells` (`hypha_sys::bell::BellTable`). Each slot occupies one 64-byte
//! cache line with its 32-bit futex/`os_sync` counter, flags (open, graph-watching),
//! monotonic generation, and owner node id. The header holds the table magic and the domain
//! graph epoch.
//!
//! Because every node maps the table once at `Transport::with_name`, waking a peer takes no
//! lock, no heap allocation, no `open`, and no `mmap` (`SHM-W1`, `SHM-D3`), and a peer
//! killed with `SIGKILL` leaves no file and leaks no mapping (#771, #772).

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::PortError;
use hypha_sys::bell::{BellTable, StopEnrollment, bell_table_bytes};

use crate::control::corrupted;
use crate::registry::{Liveness, Registry, failed, open_private};

/// Slots in a domain's bell table: one per live `WaitSet` or `GraphWatch`.
pub(crate) const BELL_SLOTS: usize = 512;

/// Magic word of a bell table: `HYBEL001`.
const BELL_TABLE_MAGIC: u64 = u64::from_le_bytes(*b"HYBEL001");

/// Header word indices in [`BellTable::header_u64`].
const HEADER_MAGIC: usize = 0;
const HEADER_GRAPH_EPOCH: usize = 1;

/// Slot metadata indices in [`BellTable::slot_u64`].
const FIELD_GENERATION: usize = 0;
const FIELD_OWNER: usize = 1;

/// Slot flags in [`BellTable::slot_flags`].
const FLAG_OPEN: u32 = 1 << 0;
const FLAG_GRAPH: u32 = 1 << 1;

/// Mask of the 48-bit generation packed into a bell handle.
const GENERATION_MASK: u64 = (1_u64 << 48) - 1;

/// Wake-ups that could not be sent.
static FAILED_NOTIFICATIONS: AtomicU64 = AtomicU64::new(0);

/// How many wake-ups this process could not send: a bell that is gone or whose wake call
/// failed. The data was sent; its reader learns of it at its next wake-up.
#[must_use]
pub fn failed_notifications() -> u64 {
    FAILED_NOTIFICATIONS.load(Ordering::Relaxed)
}

/// The path of the domain's bell table file.
pub(crate) fn bells_path(directory: &Path) -> PathBuf {
    directory.join("bells")
}

/// Pack `(slot, generation)` into a non-zero 64-bit waker handle (`0` means no waker).
fn encode_handle(slot: usize, generation: u64) -> u64 {
    let slot_word = u64::try_from(slot).unwrap_or(u64::MAX);
    ((generation & GENERATION_MASK) << 16) | (slot_word.wrapping_add(1) & 0xFFFF)
}

/// Decode a waker handle back into `(slot, generation)`, or `None` for `0` or an out-of-range
/// slot.
fn decode_handle(handle: u64) -> Option<(usize, u64)> {
    if handle == 0 {
        return None;
    }
    let slot = usize::try_from((handle & 0xFFFF).checked_sub(1)?).ok()?;
    (slot < BELL_SLOTS).then_some((slot, handle >> 16))
}

/// The bytes of a domain's bell table file.
fn table_len() -> u64 {
    let needed = u64::try_from(bell_table_bytes(BELL_SLOTS).unwrap_or(0)).unwrap_or(u64::MAX);
    needed.max(hypha_sys::shm::page_size())
}

/// Open (creating and sizing if needed) the domain's shared bell table under the registry
/// write lock.
///
/// # Errors
/// [`PortError::Backend`] when the file cannot be opened, sized, or mapped, or has bad magic.
pub(crate) fn open_bell_table(directory: &Path) -> Result<Arc<BellTable>, PortError> {
    let path = bells_path(directory);
    let file =
        open_private(&path, true).map_err(|cause| failed("cannot open the bell table", cause))?;
    let len = file.metadata().map_err(|cause| failed("cannot read the bell table", cause))?.len();
    if len < table_len() {
        hypha_sys::shm::preallocate(&file, 0, table_len())
            .map_err(|cause| failed("cannot size the bell table", cause))?;
    }
    let table = BellTable::map(&file, BELL_SLOTS)
        .map_err(|cause| failed("cannot map the bell table", cause))?;
    let magic = table
        .header_u64(HEADER_MAGIC)
        .ok_or_else(|| corrupted(&path, "has no bell table header"))?;
    let current = magic.load(Ordering::Acquire);
    if current == 0 {
        magic.store(BELL_TABLE_MAGIC, Ordering::Release);
    } else if current != BELL_TABLE_MAGIC {
        return Err(corrupted(&path, "has no bell table magic"));
    }
    Ok(Arc::new(table))
}

/// Free every open slot of `table` whose owning node is dead. A node whose file is gone keeps
/// its slots, as the transport's reclaim keeps its ports: the file of a live node can be removed
/// by hand or by a `/tmp` cleaner (#878). The caller holds the registry write lock, as every
/// [`Doorbell::bind`] does: without it, a live node could take the slot between the probe and
/// the store, and lose its bell to the store.
fn reclaim_dead_slots(directory: &Path, table: &BellTable) {
    for slot in 0..table.slots() {
        let Some(flags) = table.slot_flags(slot) else { continue };
        if flags.load(Ordering::Acquire) & FLAG_OPEN == 0 {
            continue;
        }
        let owner =
            table.slot_u64(slot, FIELD_OWNER).map_or(0, |word| word.load(Ordering::Acquire));
        if owner == 0 || crate::registry::probe(directory, owner) == Liveness::Dead {
            flags.store(0, Ordering::Release);
        }
    }
}

/// Reclaim bell slots owned by dead nodes in `directory`. The caller holds the registry write
/// lock.
///
/// # Errors
/// The message of a bell table that exists but cannot be opened or mapped.
pub(crate) fn remove_dead_bells(directory: &Path) -> Result<(), String> {
    let path = bells_path(directory);
    let file = match open_private(&path, false) {
        Ok(file) => file,
        Err(cause) if cause.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(cause) => return Err(format!("cannot open {}: {cause}", path.display())),
    };
    // A node killed while it made the table left it short, and no bell was ever bound in it.
    // The next node to open it sizes it.
    if file.metadata().is_ok_and(|metadata| metadata.len() < table_len()) {
        return Ok(());
    }
    let table = BellTable::map(&file, BELL_SLOTS)
        .map_err(|cause| format!("cannot map {}: {cause}", path.display()))?;
    reclaim_dead_slots(directory, &table);
    Ok(())
}

/// What a wake-up found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Woken {
    /// The bell was rung.
    Sent,
    /// The bell slot is closed, reused for another generation, or out of range.
    Gone,
    /// The OS wake call failed; counted.
    Failed,
}

/// The sending side of wake-ups: reads and rings slots directly in the mapped [`BellTable`].
#[derive(Debug)]
pub(crate) struct Waker {
    table: Arc<BellTable>,
    /// The bells rung, for tests that count them: one wake call each.
    #[cfg(test)]
    wake_calls: AtomicU64,
}

impl Waker {
    /// A waker backed by the domain's mapped `table`.
    pub(crate) fn new(table: Arc<BellTable>) -> Self {
        Self {
            table,
            #[cfg(test)]
            wake_calls: AtomicU64::new(0),
        }
    }

    /// How many wake calls this waker made.
    #[cfg(test)]
    pub(crate) fn wake_calls(&self) -> u64 {
        self.wake_calls.load(Ordering::Relaxed)
    }

    /// Wake the `WaitSet` or `GraphWatch` identified by `handle` (SHM-W1). Takes no lock,
    /// allocates nothing, and opens no file (SHM-D3).
    pub(crate) fn wake(&self, handle: u64) -> Woken {
        let Some((slot, expected_gen)) = decode_handle(handle) else {
            return Woken::Gone;
        };
        let Some(flags) = self.table.slot_flags(slot) else {
            // COVERAGE: `decode_handle` keeps the slot below `BELL_SLOTS`, the slots of every
            // table this crate maps, so its flags are in range.
            return Woken::Gone;
        };
        let Some(gen_word) = self.table.slot_u64(slot, FIELD_GENERATION) else {
            // COVERAGE: the generation word lies beside the flags of the same slot, so it is in
            // range when they are.
            return Woken::Gone;
        };
        if flags.load(Ordering::Acquire) & FLAG_OPEN == 0
            || gen_word.load(Ordering::Acquire) != expected_gen
        {
            return Woken::Gone;
        }
        match self.table.ring(slot) {
            Ok(()) => {
                #[cfg(test)]
                self.wake_calls.fetch_add(1, Ordering::Relaxed);
                Woken::Sent
            }
            // COVERAGE: `FUTEX_WAKE` of a mapped word fails only with EFAULT or ENOSYS, which
            // no test can make the kernel return; the wake is counted as failed.
            Err(cause) => {
                FAILED_NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
                log::debug!(target: "hypha/transport",
                    "hypha_shm: a wake-up of bell slot {slot} failed: {cause}");
                Woken::Failed
            }
        }
    }

    /// Wake a subscriber whose entry holds `waker` and `pending`: once, until its `WaitSet`
    /// takes the pending flag (SHM-W1). A subscriber with the flag raised costs no system call.
    pub(crate) fn wake_entry(&self, waker: &AtomicU64, pending: &AtomicU64) {
        self.wake_entry_interleaved(waker, pending, || {});
    }

    /// [`Self::wake_entry`] with `between` run before the flag is raised: the interleaving test
    /// moves the subscriber to another `WaitSet` there.
    fn wake_entry_interleaved(
        &self,
        waker: &AtomicU64,
        pending: &AtomicU64,
        between: impl FnOnce(),
    ) {
        if waker.load(Ordering::Acquire) == 0 {
            return;
        }
        between();
        if pending.swap(1, Ordering::AcqRel) != 0 {
            return;
        }
        // The bell is read after the flag is raised. A `WaitSet` that took the subscriber over
        // meanwhile sets its bell and then takes the flag: it finds this flag, or this load
        // finds its bell.
        match self.wake(waker.load(Ordering::Acquire)) {
            Woken::Sent => {}
            Woken::Gone => {
                FAILED_NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
            }
            // COVERAGE: a wake fails only when `FUTEX_WAKE` does (see `wake`); the flag is then
            // lowered so the next send tries again.
            Woken::Failed => pending.store(0, Ordering::Release),
        }
    }
}

/// The receiving side: one allocated slot of the domain's [`BellTable`], released on drop.
#[derive(Debug)]
pub(crate) struct Doorbell {
    table: Arc<BellTable>,
    slot: usize,
    handle: u64,
    _stop: StopEnrollment,
}

impl Doorbell {
    /// Allocate a bell slot for `owner_node` under the locked `registry`.
    ///
    /// # Errors
    /// [`PortError::Backend`] (32) when the table has no free slot or this process has
    /// enrolled too many bells for stop wake-ups.
    pub(crate) fn bind(
        registry: &Registry,
        table: &Arc<BellTable>,
        owner_node: u64,
    ) -> Result<Self, PortError> {
        let refused = |what: &str, cause: &dyn core::fmt::Display| {
            log::error!(target: "hypha/transport", "hypha_shm: cannot bind bell: {what}: {cause}");
            PortError::Backend(32)
        };
        let find_free = || {
            (0..table.slots()).find(|slot| {
                table
                    .slot_flags(*slot)
                    .is_some_and(|flags| flags.load(Ordering::Acquire) & FLAG_OPEN == 0)
            })
        };
        let slot = if let Some(slot) = find_free() {
            slot
        } else {
            reclaim_dead_slots(registry.directory(), table);
            find_free().ok_or_else(|| refused("bell table is full", &BELL_SLOTS))?
        };
        // Enroll before marking the slot open: if enrollment fails (e.g. >256 bells in one
        // process), the slot stays untouched and nothing leaks (#772).
        let stop = table
            .enroll_for_stop(slot)
            .map_err(|cause| refused("too many bells in this process", &cause))?;
        let gen_word =
            table.slot_u64(slot, FIELD_GENERATION).ok_or_else(|| refused("invalid slot", &slot))?;
        let next_gen = (gen_word.load(Ordering::Acquire).wrapping_add(1) & GENERATION_MASK).max(1);
        gen_word.store(next_gen, Ordering::Release);
        if let Some(owner_word) = table.slot_u64(slot, FIELD_OWNER) {
            owner_word.store(owner_node, Ordering::Release);
        }
        if let Some(flags) = table.slot_flags(slot) {
            flags.store(FLAG_OPEN, Ordering::Release);
        }
        let handle = encode_handle(slot, next_gen);
        Ok(Self { table: Arc::clone(table), slot, handle, _stop: stop })
    }

    /// The packed `(slot, generation)` handle stored in subscriber `WAKER` fields.
    pub(crate) const fn handle(&self) -> u64 {
        self.handle
    }

    /// Enable or disable graph-event notifications on this bell (#770).
    pub(crate) fn set_graph_watching(&self, watching: bool) {
        if let Some(flags) = self.table.slot_flags(self.slot) {
            if watching {
                flags.fetch_or(FLAG_GRAPH, Ordering::AcqRel);
            } else {
                flags.fetch_and(!FLAG_GRAPH, Ordering::AcqRel);
            }
        } // COVERAGE: a bound slot is in range
    }

    /// The ring counter: read it before looking for work, and wait on it.
    pub(crate) fn current(&self) -> u32 {
        self.table.current(self.slot).unwrap_or(0)
    }

    /// Wait until the counter differs from `seen`, a ring wakes the wait, or `timeout`
    /// passes; `None` waits without end. A signal ends the wait without an error.
    ///
    /// # Errors
    /// [`PortError::Backend`] (34) when the wait fails.
    pub(crate) fn wait(
        &self,
        seen: u32,
        timeout: Option<core::time::Duration>,
    ) -> Result<(), PortError> {
        match self.table.wait(self.slot, seen, timeout) {
            Ok(_) => Ok(()),
            // COVERAGE: `FUTEX_WAIT` of a mapped word fails only with EFAULT or EINVAL, which
            // no test can make the kernel return.
            Err(cause) => {
                log::error!(target: "hypha/transport", "hypha_shm: a wait failed: {cause}");
                Err(PortError::Backend(34))
            }
        }
    }
}

impl Drop for Doorbell {
    fn drop(&mut self) {
        // One store ends the ownership. The owner word stays: another node may bind the slot
        // right after it, and a store to that word would then be to the other node's bell.
        if let Some(flags) = self.table.slot_flags(self.slot) {
            flags.store(0, Ordering::Release);
        }
    }
}

/// The graph event of one domain, backed by the header and `FLAG_GRAPH` bits of [`BellTable`].
#[derive(Debug)]
pub(crate) struct Graph {
    table: Arc<BellTable>,
}

impl Graph {
    /// View the graph event in `table`.
    pub(crate) const fn new(table: Arc<BellTable>) -> Self {
        Self { table }
    }

    /// The epoch: it changes whenever an endpoint comes or goes.
    pub(crate) fn epoch(&self) -> u64 {
        self.table.header_u64(HEADER_GRAPH_EPOCH).map_or(0, |word| word.load(Ordering::Acquire))
    }

    /// An endpoint came or went: bump the epoch and ring every graph watcher. The bell of a
    /// node that died is rung in vain until a reclaim clears it under the registry lock.
    pub(crate) fn notify(&self) {
        if let Some(word) = self.table.header_u64(HEADER_GRAPH_EPOCH) {
            word.fetch_add(1, Ordering::AcqRel);
        }
        for slot in 0..self.table.slots() {
            let Some(flags) = self.table.slot_flags(slot) else { continue };
            if flags.load(Ordering::Acquire) & (FLAG_OPEN | FLAG_GRAPH) != (FLAG_OPEN | FLAG_GRAPH)
            {
                continue;
            }
            let _ = self.table.ring(slot);
        }
    }
}

/// Backend error code of a corrupted bell table (re-exported for tests).
#[cfg(test)]
const BELL_CORRUPTED: u32 = crate::control::BACKEND_CORRUPTED;

#[cfg(test)]
mod tests {
    use core::time::Duration;
    use std::sync::atomic::{AtomicU64, Ordering};

    use hypha_core::port::PortError;
    use hypha_sys::bell::BellTable;

    use super::{
        BELL_CORRUPTED, Doorbell, FIELD_OWNER, Graph, Waker, Woken, bells_path,
        failed_notifications, open_bell_table, remove_dead_bells,
    };
    use crate::fault_tests::{send, spec};
    use crate::registry::{Access, BACKEND_REGISTRY, NodeFile, Registry, node_path};
    use crate::test_log::{install, logged};
    use crate::waitset::{Answer, Call, EventOutcome, Next, Progression, Trigger, WaitSet};
    use crate::{Subscriber, Transport};

    /// Gives every slot of a bell table back when it drops. A test that fills the table of the
    /// domain, which outlives it, clears it at its start and its end, also after a failure.
    struct Cleared<'a>(&'a BellTable);

    impl Cleared<'_> {
        fn clear(&self) {
            for slot in 0..self.0.slots() {
                self.0.slot_flags(slot).expect("flags").store(0, Ordering::Release);
                let owner = self.0.slot_u64(slot, super::FIELD_OWNER).expect("owner");
                owner.store(0, Ordering::Release);
            }
        }
    }

    impl Drop for Cleared<'_> {
        fn drop(&mut self) {
            self.clear();
        }
    }

    fn directory(label: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hypha_shm_wake_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("nodes")).expect("create");
        directory
    }

    /// A node file nobody locks: a dead node.
    fn dead_node(directory: &std::path::Path, id: u64) {
        std::fs::write(node_path(directory, id), "ghost\n42\nexe\n").expect("write");
    }

    fn rung_since(doorbell: &Doorbell, seen: u32) -> bool {
        doorbell.wait(seen, Some(Duration::ZERO)).expect("wait");
        doorbell.current() != seen
    }

    /// SHM-W1: a subscriber with the pending flag raised costs no system call; one that took
    /// the flag costs one. A `WaitSet` that closed or whose handle is invalid says `Gone`.
    #[test]
    fn a_wake_is_sent_once_until_the_flag_is_taken() {
        let directory = directory("once");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let table = open_bell_table(&directory).expect("table");
        let node = NodeFile::register(&registry, "waker_once").expect("node");
        let doorbell = Doorbell::bind(&registry, &table, node.id()).expect("bind");
        drop(registry);
        let waker = Waker::new(table);
        let handle = doorbell.handle();
        let (id, pending) = (AtomicU64::new(handle), AtomicU64::new(0));
        let seen = doorbell.current();
        waker.wake_entry(&id, &pending);
        assert_eq!(waker.wake_calls(), 1, "an idle subscriber costs one wake call");
        waker.wake_entry(&id, &pending);
        waker.wake_entry(&id, &pending);
        assert_eq!(waker.wake_calls(), 1, "a pending subscriber costs none");
        assert_eq!(doorbell.current(), seen.wrapping_add(1));
        assert!(rung_since(&doorbell, seen));
        assert_eq!(pending.swap(0, Ordering::AcqRel), 1);
        waker.wake_entry(&id, &pending);
        assert_eq!(waker.wake_calls(), 2, "a subscriber that took its flag costs one again");
        assert_eq!(waker.wake(0), Woken::Gone, "0 is no handle");
        assert_eq!(waker.wake(0xDEAD_BEEF), Woken::Gone, "out of range handle");
        drop(doorbell);
        assert_eq!(waker.wake(handle), Woken::Gone, "a closed bell is gone");
        drop(node);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// One turn of `waitset`, whose ready registrations take a sample of `subscriber`.
    fn one_turn(waitset: &WaitSet, subscriber: &Subscriber) {
        let mut run = waitset.start_run(Some(Duration::ZERO));
        loop {
            let answer = match run.next(waitset, |_| None) {
                Next::Call(Call::Event(_)) => {
                    Answer::Event(match subscriber.try_receive().expect("a receive") {
                        Some(_) => EventOutcome::MoreWork,
                        None => EventOutcome::Drained,
                    })
                }
                Next::Call(_) => Answer::Progress(Progression::Continue),
                Next::End(_) => return,
            };
            assert!(run.answer(answer).is_none(), "the turn does not end the run");
        }
    }

    /// A publish to an idle subscriber makes one wake call; further publishes to it make
    /// none while it has not looked, and one again after its `WaitSet` took the flag (#655).
    #[test]
    fn a_publish_costs_one_wake_call_per_idle_subscriber_and_none_for_a_busy_one() {
        let transport = Transport::with_name("wake_calls").expect("a transport");
        let topic = "/wake_calls/topic";
        let publisher = transport.publish(&spec(topic, 8)).expect("a publisher");
        let subscriber = transport.subscribe(&spec(topic, 8)).expect("a subscriber");
        let mut waitset = transport.waitset("wake_calls_ctl").expect("a WaitSet");
        let listeners = subscriber.open_listeners().expect("listeners");
        waitset.attach(listeners, Trigger::Event).expect("attach");
        one_turn(&waitset, &subscriber);

        let before = transport.wake_calls();
        for sequence in 1..=5 {
            send(&publisher, 1, sequence).expect("a send");
        }
        assert_eq!(transport.wake_calls() - before, 1, "five sends to an idle subscriber");
        one_turn(&waitset, &subscriber);
        send(&publisher, 1, 6).expect("a send");
        assert_eq!(transport.wake_calls() - before, 2, "the WaitSet took the flag");
    }

    /// `SHM-K3`: an admission wakes the subscriber it admits. An idle latched publisher admits a
    /// subscriber that joined, at its housekeeping with no send, and its `WaitSet` is woken
    /// once to read the latched sample.
    #[test]
    fn an_admission_wakes_the_subscriber_it_admits() {
        let transport = Transport::with_name("wake_admit").expect("a transport");
        let topic = "/wake_admit/topic";
        let publisher = transport.publish(&spec(topic, 8).latched()).expect("a publisher");
        send(&publisher, 1, 1).expect("the latched sample");
        let subscriber = transport.subscribe(&spec(topic, 8)).expect("a subscriber");
        let mut waitset = transport.waitset("wake_admit_ctl").expect("a WaitSet");
        let listeners = subscriber.open_listeners().expect("listeners");
        waitset.attach(listeners, Trigger::Event).expect("attach");
        one_turn(&waitset, &subscriber);
        let before = transport.wake_calls();
        publisher.housekeep();
        assert_eq!(transport.wake_calls() - before, 1, "the admission woke it once");
    }

    /// SHM-W1: a subscriber that moves to another `WaitSet` while a publisher is about to raise
    /// its flag is woken there: the old bell would leave the flag raised and the new `WaitSet`
    /// asleep.
    #[test]
    fn a_wake_during_a_move_to_another_waitset_rings_the_new_bell() {
        let directory = directory("move");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let table = open_bell_table(&directory).expect("table");
        let node = NodeFile::register(&registry, "move").expect("node");
        let bind = || Doorbell::bind(&registry, &table, node.id()).expect("bind");
        let (old, new) = (bind(), bind());
        let (waker, pending) = (AtomicU64::new(old.handle()), AtomicU64::new(0));
        let seen = new.current();
        Waker::new(std::sync::Arc::clone(&table)).wake_entry_interleaved(&waker, &pending, || {
            waker.store(new.handle(), Ordering::Release);
            assert_eq!(pending.swap(0, Ordering::AcqRel), 0, "the new WaitSet finds no flag");
        });
        assert!(rung_since(&new, seen), "the bell of the new WaitSet");
        assert_eq!(pending.load(Ordering::Acquire), 1);
        drop((old, new, node, registry));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// The graph event bumps its epoch and rings the watchers. It clears no slot, not even one of
    /// a dead (`SIGKILL`ed) watcher: it holds no lock, so a live node could have taken the slot
    /// since it looked. The reclaim clears it.
    #[test]
    fn the_graph_event_rings_the_watchers_and_the_reclaim_clears_the_dead_ones() {
        let directory = directory("graph");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let table = open_bell_table(&directory).expect("table");
        let live = NodeFile::register(&registry, "live_watcher").expect("live");
        let live_bell = Doorbell::bind(&registry, &table, live.id()).expect("live bell");
        live_bell.set_graph_watching(true);
        // Dead node 99 (a node file nobody locks) owns a graph-watching bell slot (SIGKILL).
        dead_node(&directory, 99);
        let dead_bell = Doorbell::bind(&registry, &table, 99).expect("dead bell");
        dead_bell.set_graph_watching(true);
        let dead_handle = dead_bell.handle();
        drop(registry);

        let graph = Graph::new(std::sync::Arc::clone(&table));
        let waker = Waker::new(std::sync::Arc::clone(&table));
        let before = graph.epoch();
        let seen = live_bell.current();
        graph.notify();
        assert_eq!(graph.epoch(), before + 1);
        assert!(rung_since(&live_bell, seen), "live watcher was rung");
        assert_eq!(waker.wake(dead_handle), Woken::Sent, "a graph event clears no slot");

        // Reclaiming dead bells frees any remaining dead non-graph bell slots too.
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        dead_node(&directory, 100);
        let dead_only = Doorbell::bind(&registry, &table, 100).expect("dead non-graph bell");
        let dead_only_handle = dead_only.handle();
        // As after a SIGKILL, the bell is not dropped before the reclaim.
        drop(registry);
        remove_dead_bells(&directory).expect("reclaim");
        assert_eq!(waker.wake(dead_only_handle), Woken::Gone, "reclaim freed dead bell slot");
        assert_eq!(waker.wake(dead_handle), Woken::Gone, "and the slot of the dead watcher");

        // A bell that drops gives its slot back in one store: the owner word may be the next
        // owner's right after it, and a reclaim clears an open slot without an owner.
        let slot = live_bell.slot;
        drop((dead_only, dead_bell, live_bell));
        let owner = table.slot_u64(slot, FIELD_OWNER).expect("the slot's owner");
        assert_eq!(owner.load(Ordering::Acquire), live.id());
        drop(live);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A bell whose owner's node file is gone is kept, by the graph event and by the reclaim:
    /// the file of a live node can be removed by hand or by a `/tmp` cleaner (#878).
    #[test]
    fn a_bell_whose_node_file_is_gone_is_kept() {
        let directory = directory("file_gone");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let table = open_bell_table(&directory).expect("table");
        let node = NodeFile::register(&registry, "file_gone").expect("node");
        let bell = Doorbell::bind(&registry, &table, node.id()).expect("bell");
        bell.set_graph_watching(true);
        drop(registry);
        std::fs::remove_file(node_path(&directory, node.id())).expect("remove the node file");

        Graph::new(std::sync::Arc::clone(&table)).notify();
        remove_dead_bells(&directory).expect("reclaim");
        let seen = bell.current();
        assert_eq!(Waker::new(table).wake(bell.handle()), Woken::Sent, "the bell is kept");
        assert!(rung_since(&bell, seen));
        drop((bell, node));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A wake-up to a gone handle is counted once and keeps the pending flag raised.
    #[test]
    fn a_wake_that_finds_no_bell_is_counted_as_failed() {
        let directory = directory("gone");
        let table = open_bell_table(&directory).expect("table");
        let waker = Waker::new(table);
        let (id, pending) = (AtomicU64::new(0xDEAD_BEEF), AtomicU64::new(0));
        let before = failed_notifications();
        waker.wake_entry(&id, &pending);
        assert_eq!(pending.load(Ordering::Acquire), 1, "the flag is raised either way");
        assert!(failed_notifications() > before);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A bell table that exists but cannot be opened fails the reclaim with a message that names
    /// the file.
    #[test]
    fn a_bell_table_that_cannot_be_opened_fails_the_reclaim() {
        let directory = directory("unopenable_reclaim");
        assert_eq!(remove_dead_bells(&directory), Ok(()), "no table, nothing to reclaim");
        std::fs::create_dir_all(bells_path(&directory)).expect("a directory in place of the file");
        let message = remove_dead_bells(&directory).expect_err("a directory cannot be opened");
        assert!(message.starts_with("cannot open "), "{message}");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// FM-100: a bell table that cannot be opened, or cannot be sized, is refused with the registry's
    /// backend error, and the log names which step failed. Nothing is mapped, so no table exists.
    #[test]
    fn a_bell_table_that_cannot_be_opened_or_sized_is_refused() {
        install();
        let directory = directory("unopenable");
        // A directory in the place of the file cannot be opened for writing, as root either.
        std::fs::create_dir(bells_path(&directory)).expect("a directory in its place");
        assert_eq!(
            open_bell_table(&directory).err(),
            Some(PortError::Backend(BACKEND_REGISTRY)),
            "a bell table that is a directory"
        );
        assert!(logged(log::Level::Error, "cannot open the bell table"));
        std::fs::remove_dir(bells_path(&directory)).expect("clear");

        // A file that opens, is too short and cannot grow cannot be sized.
        std::os::unix::fs::symlink("/dev/null", bells_path(&directory)).expect("link");
        assert_eq!(
            open_bell_table(&directory).err(),
            Some(PortError::Backend(BACKEND_REGISTRY)),
            "a bell table that cannot grow"
        );
        assert!(logged(log::Level::Error, "cannot size the bell table"));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// FM-102: a `WaitSet` whose bell the full table cannot hold is not created (backend code 32). The
    /// table keeps the slots it had, and a `WaitSet` is made once a slot is free. The slots belong to a
    /// node whose file is gone, which the reclaim keeps (#878).
    #[test]
    fn a_waitset_is_refused_when_the_bell_table_is_full_and_leaves_no_slot() {
        install();
        let transport = Transport::with_name("bell_full").expect("a transport");
        let directory = crate::domain::directory().expect("the domain").to_path_buf();
        let table = open_bell_table(&directory).expect("the shared table");
        let open_slots = || {
            (0..table.slots())
                .filter(|&slot| {
                    table
                        .slot_flags(slot)
                        .is_some_and(|flags| flags.load(Ordering::Acquire) & super::FLAG_OPEN != 0)
                })
                .count()
        };
        // The domain outlives the test: every slot is given back at its start and its end, also
        // after a failure. Only this test's node uses the domain, so no live bell is lost.
        let cleared = Cleared(&table);
        cleared.clear();
        assert_eq!(open_slots(), 0, "no bell of this node yet");
        for slot in 0..table.slots() {
            table.slot_u64(slot, super::FIELD_OWNER).expect("owner").store(999, Ordering::Release);
            table.slot_flags(slot).expect("flags").store(super::FLAG_OPEN, Ordering::Release);
        }

        assert_eq!(transport.waitset("full").err(), Some(PortError::Backend(32)));
        assert_eq!(transport.graph_watch().err(), Some(PortError::Backend(32)));
        assert!(logged(log::Level::Error, "bell table is full"));
        assert_eq!(open_slots(), table.slots(), "a refusal opens and frees no slot");

        table.slot_flags(7).expect("flags").store(0, Ordering::Release);
        let waitset = transport.waitset("room").expect("a WaitSet once a slot is free");
        assert_eq!(open_slots(), table.slots(), "the free slot is the WaitSet's");
        drop(waitset);
        assert_eq!(open_slots(), table.slots().saturating_sub(1), "its slot is free again");
    }

    /// A bell table file with corrupt magic is refused with `BACKEND_CORRUPTED`.
    #[test]
    fn a_corrupt_bell_table_magic_is_refused() {
        use std::os::unix::fs::FileExt as _;
        let directory = directory("corrupt_magic");
        let table = open_bell_table(&directory).expect("table");
        drop(table);
        std::fs::OpenOptions::new()
            .write(true)
            .open(bells_path(&directory))
            .expect("open")
            .write_all_at(&12345_u64.to_le_bytes(), 0)
            .expect("corrupt");
        assert_eq!(open_bell_table(&directory).err(), Some(PortError::Backend(BELL_CORRUPTED)));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// Binding past the 256-bell per-process enrollment cap fails cleanly without leaking any
    /// bell table slot (#772).
    #[test]
    fn failed_bind_past_enrollment_cap_leaks_no_slot() {
        let directory = directory("enroll_cap");
        let registry = Registry::lock(&directory, Access::Write).expect("lock");
        let table = open_bell_table(&directory).expect("table");
        let node = NodeFile::register(&registry, "enroll_cap").expect("node");
        let mut bells = Vec::new();
        for _ in 0..256 {
            bells.push(Doorbell::bind(&registry, &table, node.id()).expect("bind"));
        }
        assert_eq!(
            Doorbell::bind(&registry, &table, node.id()).err(),
            Some(PortError::Backend(32)),
            "257th bell hits process enrollment cap"
        );
        // Slot 256 must NOT be marked open after the failed bind.
        let open_count = (0..table.slots())
            .filter(|&slot| {
                table
                    .slot_flags(slot)
                    .is_some_and(|flags| flags.load(Ordering::Acquire) & super::FLAG_OPEN != 0)
            })
            .count();
        assert_eq!(open_count, 256, "failed bind left no open slot in the bell table");
        bells.pop();
        let rebound = Doorbell::bind(&registry, &table, node.id()).expect("rebind after drop");
        drop((rebound, bells, node, registry));
        std::fs::remove_dir_all(directory).expect("remove");
    }
}

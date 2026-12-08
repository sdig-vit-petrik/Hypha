//! Wake-ups (`docs/design/shm-transport.md` §7).
//!
//! A `WaitSet` owns one bell, the file `waitsets/<id>.bell`: a page that holds a 32-bit wait
//! word (`hypha_sys::bell`). A sender maps the bell once, keeps the mapping by id and rings
//! it: one atomic increment and one `FUTEX_WAKE`. The `WaitSet` reads the word before it
//! looks for work and waits on the value it read, so a ring that comes after the read ends
//! the wait at once (SHM-W1, SHM-W2). The graph event is an epoch in the file `graph` and
//! the watcher marks in `graph.d/`: a change bumps the epoch and rings each watcher.

use std::collections::HashMap;
use std::fs::{DirBuilder, File, TryLockError};
use std::io::ErrorKind;
use std::os::unix::fs::DirBuilderExt as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use hypha_core::port::PortError;
use hypha_sys::bell::Bell;
use hypha_sys::shm::AtomicMapping;

use crate::locked;
use crate::registry::{entries_of, failed, open_private, remove_file_if_present};

/// Wake-ups that could not be sent.
static FAILED_NOTIFICATIONS: AtomicU64 = AtomicU64::new(0);

/// How many wake-ups this process could not send: a bell that cannot be opened, mapped or
/// rung for another reason than that its `WaitSet` is gone. The data was sent; its reader
/// learns of it at its next wake-up.
#[must_use]
pub fn failed_notifications() -> u64 {
    FAILED_NOTIFICATIONS.load(Ordering::Relaxed)
}

/// The bell path of `WaitSet` `id` in the domain `directory`.
pub(crate) fn bell_path(directory: &Path, id: u64) -> PathBuf {
    directory.join("waitsets").join(format!("{id}.bell"))
}

/// The directory of the graph event's watcher marks.
fn watchers(directory: &Path) -> PathBuf {
    directory.join("graph.d")
}

/// Remove what dead `WaitSet`s left in the domain in `directory`: each bell no process holds,
/// and each graph mark whose bell is gone. The caller holds the registry write lock, and a
/// bell is bound under it, so a bell found unlocked has no owner and none is taking it.
///
/// # Errors
/// The message of a directory that cannot be listed or a file that cannot be removed.
pub(crate) fn remove_dead_bells(directory: &Path) -> Result<(), String> {
    for entry in entries_of(&directory.join("waitsets"))? {
        let path = entry.path();
        if path.extension().is_none_or(|extension| extension != "bell") {
            continue;
        }
        let file = match open_private(&path, false) {
            Ok(file) => file,
            Err(cause) if cause.kind() == ErrorKind::NotFound => continue,
            Err(cause) => return Err(format!("cannot open {}: {cause}", path.display())),
        };
        match file.try_lock_shared() {
            Ok(()) => remove_file_if_present(&path)?,
            Err(TryLockError::WouldBlock) => {}
            Err(TryLockError::Error(cause)) => {
                return Err(format!("cannot probe {}: {cause}", path.display()));
            }
        }
    }
    for entry in entries_of(&watchers(directory))? {
        let id = entry.file_name().to_str().and_then(|name| name.parse::<u64>().ok());
        if id.is_some_and(|id| !bell_path(directory, id).exists()) {
            remove_file_if_present(&entry.path())?;
        }
    }
    Ok(())
}

/// What a wake-up found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Woken {
    /// The bell was rung.
    Sent,
    /// The bell is closed, its file is gone or its owner is dead: its `WaitSet` is gone.
    Gone,
    /// The bell could not be opened, mapped or rung; counted.
    Failed,
}

/// The sending side of wake-ups: the bells of this process's peers, mapped once each.
#[derive(Debug)]
pub(crate) struct Waker {
    directory: PathBuf,
    /// The mapped bells by `WaitSet` id. A wake takes the lock for a lookup and an `Arc`
    /// clone, never for the system call. A bell is mapped and inserted on the first wake of
    /// its id (a change of the graph); a wake that finds the bell closed removes it.
    bells: Mutex<HashMap<u64, Arc<Bell>>>,
    /// The bells rung, for the tests that count them: one `FUTEX_WAKE` each.
    #[cfg(test)]
    wake_calls: AtomicU64,
}

impl Waker {
    /// A waker for the domain in `directory`.
    pub(crate) fn new(directory: &Path) -> Self {
        Self {
            directory: directory.to_path_buf(),
            bells: Mutex::new(HashMap::new()),
            #[cfg(test)]
            wake_calls: AtomicU64::new(0),
        }
    }

    /// How many wake calls this waker made.
    #[cfg(test)]
    pub(crate) fn wake_calls(&self) -> u64 {
        self.wake_calls.load(Ordering::Relaxed)
    }

    /// Wake `WaitSet` `id` (SHM-W1). Allocates only for the first wake of an id, which maps
    /// its bell (SHM-D3).
    pub(crate) fn wake(&self, id: u64) -> Woken {
        let cached = locked(&self.bells).get(&id).cloned();
        let woken = match cached {
            Some(bell) => ring(id, &bell),
            None => self.wake_new(id),
        };
        #[cfg(test)]
        if woken == Woken::Sent {
            self.wake_calls.fetch_add(1, Ordering::Relaxed);
        }
        if woken == Woken::Gone {
            locked(&self.bells).remove(&id);
        }
        woken
    }

    /// The first wake of `id`: map its bell, ring it, and keep the mapping.
    fn wake_new(&self, id: u64) -> Woken {
        let bell = match self.map(id) {
            Ok(bell) => Arc::new(bell),
            Err(woken) => return woken,
        };
        let woken = ring(id, &bell);
        if woken != Woken::Gone {
            let mut bells = locked(&self.bells);
            // A closed bell is dropped here, so a process that outlives many `WaitSet`s of
            // others keeps no mapping of each.
            bells.retain(|_, held| !held.is_closed());
            bells.insert(id, bell);
        }
        woken
    }

    /// Map the bell of `id`. `Gone` for a file that is missing or that no process holds.
    fn map(&self, id: u64) -> Result<Bell, Woken> {
        let path = bell_path(&self.directory, id);
        let unusable = |what: &str, cause: &dyn core::fmt::Display| {
            FAILED_NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
            log::debug!(target: "hypha/transport", "hypha_shm: a wake-up of WaitSet {id} failed: {what}: {cause}");
            Woken::Failed
        };
        let file = match open_private(&path, false) {
            Ok(file) => file,
            Err(cause) if cause.kind() == ErrorKind::NotFound => return Err(Woken::Gone),
            Err(cause) => return Err(unusable("cannot open its bell", &cause)),
        };
        // The owner holds an exclusive lock for its life; the kernel drops it when the owner
        // dies in any way. A lock that can be taken means nobody owns the bell any more.
        match file.try_lock_shared() {
            Err(TryLockError::WouldBlock) => {}
            Ok(()) => return Err(Woken::Gone),
            // COVERAGE: `flock` of a regular file that was just opened fails only with ENOMEM
            // or ENOLCK, which no test can make the kernel return.
            Err(TryLockError::Error(cause)) => {
                return Err(unusable("cannot probe its bell", &cause));
            }
        }
        Bell::map(&file).map_err(|cause| unusable("cannot map its bell", &cause))
    }

    /// Wake a subscriber whose entry holds `waker` and `pending`: once, until its `WaitSet`
    /// takes the pending flag (SHM-W1). A subscriber with the flag raised costs no system call.
    ///
    /// A wake that failed (the bell cannot be opened, mapped or rung) lowers the flag again,
    /// so the next send tries once more. A `WaitSet` that is gone keeps the flag raised: no
    /// try can reach it, and its subscriber's next `WaitSet` takes the flag at its first scan.
    pub(crate) fn wake_entry(&self, waker: &AtomicU64, pending: &AtomicU64) {
        let id = waker.load(Ordering::Acquire);
        if id == 0 || pending.swap(1, Ordering::AcqRel) != 0 {
            return;
        }
        match self.wake(id) {
            Woken::Sent => {}
            Woken::Gone => {
                FAILED_NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
            }
            Woken::Failed => pending.store(0, Ordering::Release),
        }
    }
}

/// Ring `bell` of `WaitSet` `id`.
fn ring(id: u64, bell: &Bell) -> Woken {
    if bell.is_closed() {
        return Woken::Gone;
    }
    match bell.ring() {
        Ok(()) => Woken::Sent,
        // COVERAGE: `FUTEX_WAKE` of a mapped word fails only with EFAULT or ENOSYS, which
        // no test can make the kernel return; the wake is counted as failed.
        Err(cause) => {
            FAILED_NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
            log::debug!(target: "hypha/transport", "hypha_shm: a wake-up of WaitSet {id} failed: {cause}");
            Woken::Failed
        }
    }
}

/// The receiving side: the bell of one `WaitSet`, locked by its owner and removed on drop.
#[derive(Debug)]
pub(crate) struct Doorbell {
    bell: Bell,
    path: PathBuf,
    /// Holds the exclusive lock that says the owner lives.
    _owner: File,
}

impl Doorbell {
    /// Create and lock the bell of `WaitSet` `id`.
    ///
    /// # Errors
    /// [`PortError::Backend`] (32) when the bell cannot be created, locked, sized or mapped.
    pub(crate) fn bind(directory: &Path, id: u64) -> Result<Self, PortError> {
        let path = bell_path(directory, id);
        let refused = |what: &str, cause: &dyn core::fmt::Display| {
            log::error!(target: "hypha/transport", "hypha_shm: cannot bind {}: {what}: {cause}", path.display());
            PortError::Backend(32)
        };
        let file = open_private(&path, true).map_err(|cause| refused("cannot open", &cause))?;
        file.try_lock().map_err(|cause| refused("already bound", &cause))?;
        let page = hypha_sys::shm::page_size();
        let len = file.metadata().map_err(|cause| refused("cannot read", &cause))?.len();
        // Sizing a file that already holds the page again changes nothing.
        if len < page {
            hypha_sys::shm::preallocate(&file, 0, page)
                .map_err(|cause| refused("cannot size", &cause))?;
        }
        let mut bell = Bell::map(&file).map_err(|cause| refused("cannot map", &cause))?;
        bell.enroll_for_stop()
            .map_err(|cause| refused("too many bells in this process", &cause))?;
        bell.set_closed(false);
        Ok(Self { bell, path, _owner: file })
    }

    /// The ring counter: read it before looking for work, and wait on it.
    pub(crate) fn current(&self) -> u32 {
        self.bell.current()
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
        match self.bell.wait(seen, timeout) {
            Ok(_) => Ok(()),
            // COVERAGE: `FUTEX_WAIT` of a mapped word fails only with EFAULT, EINVAL or ENOSYS
            // (it reports an interrupting signal as a wake, not an error), which no test can
            // make the kernel return. The caller gets Backend(34) and its run ends.
            Err(cause) => {
                log::error!(target: "hypha/transport", "hypha_shm: a wait failed: {cause}");
                Err(PortError::Backend(34))
            }
        }
    }
}

impl Drop for Doorbell {
    fn drop(&mut self) {
        // The senders that mapped the bell see the flag and stop ringing it.
        self.bell.set_closed(true);
        crate::registry::step();
        let _ = std::fs::remove_file(&self.path);
    }
}

/// The graph event of one domain.
#[derive(Debug)]
pub(crate) struct Graph {
    epoch: AtomicMapping,
    directory: PathBuf,
}

impl Graph {
    /// Open the graph event of the domain in `directory`, creating it.
    ///
    /// # Errors
    /// [`PortError::Backend`] when its file cannot be created or mapped.
    pub(crate) fn open(directory: &Path) -> Result<Self, PortError> {
        let file: File = open_private(&directory.join("graph"), true)
            .map_err(|cause| failed("cannot open the graph event", cause))?;
        let page = hypha_sys::shm::page_size();
        let len =
            file.metadata().map_err(|cause| failed("cannot read the graph event", cause))?.len();
        // Sizing a file that already holds the page again changes nothing.
        if len < page {
            hypha_sys::shm::preallocate(&file, 0, page)
                .map_err(|cause| failed("cannot size the graph event", cause))?;
        }
        let page = usize::try_from(page).unwrap_or(4096);
        let epoch = AtomicMapping::map(&file, 0, page)
            .map_err(|cause| failed("cannot map the graph event", cause))?;
        DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(watchers(directory))
            .map_err(|cause| failed("cannot create graph.d", cause))?;
        Ok(Self { epoch, directory: directory.to_path_buf() })
    }

    fn word(&self) -> Option<&AtomicU64> {
        self.epoch.atomics_u64(0, 1)?.first()
    }

    /// The epoch: it changes whenever an endpoint comes or goes.
    pub(crate) fn epoch(&self) -> u64 {
        self.word().map_or(0, |word| word.load(Ordering::Acquire))
    }

    /// An endpoint came or went: bump the epoch and ring every watcher. A watcher whose
    /// bell is gone loses its mark.
    pub(crate) fn notify(&self, waker: &Waker) {
        if let Some(word) = self.word() {
            word.fetch_add(1, Ordering::AcqRel);
        }
        let Ok(entries) = std::fs::read_dir(watchers(&self.directory)) else { return };
        for entry in entries.flatten() {
            let Some(id) = entry.file_name().to_str().and_then(|name| name.parse::<u64>().ok())
            else {
                continue;
            };
            if waker.wake(id) == Woken::Gone {
                crate::registry::step();
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Watch the event with `WaitSet` `id`'s bell, until the mark drops.
    ///
    /// # Errors
    /// [`PortError::Backend`] when the mark cannot be written.
    pub(crate) fn watch(&self, id: u64) -> Result<WatchMark, PortError> {
        let path = watchers(&self.directory).join(id.to_string());
        let _file = open_private(&path, true)
            .map_err(|cause| failed("cannot watch the graph event", cause))?;
        Ok(WatchMark { path })
    }
}

/// A watcher's mark in `graph.d/`, removed on drop.
#[derive(Debug)]
pub(crate) struct WatchMark {
    path: PathBuf,
}

impl Drop for WatchMark {
    fn drop(&mut self) {
        crate::registry::step();
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
mod tests {
    use core::time::Duration;
    use std::sync::atomic::{AtomicU64, Ordering};

    use hypha_core::port::dispatch::AttachmentId;

    use super::{Doorbell, Graph, Waker, Woken, bell_path, failed_notifications};
    use crate::fault_tests::{send, spec};
    use crate::test_log::{install, logged};
    use crate::waitset::{Dispatcher, EventOutcome, Progression, Trigger};
    use crate::{Subscriber, Transport};

    fn directory(label: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hypha_shm_wake_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("waitsets")).expect("create");
        directory
    }

    /// Whether a wait on `seen` ends at once: the bell was rung since `seen` was read.
    fn rung_since(doorbell: &Doorbell, seen: u32) -> bool {
        doorbell.wait(seen, Some(Duration::ZERO)).expect("wait");
        doorbell.current() != seen
    }

    /// SHM-W1: a subscriber with the pending flag raised costs no system call; one that took
    /// the flag costs one. A `WaitSet` that is gone says so.
    #[test]
    fn a_wake_is_sent_once_until_the_flag_is_taken() {
        let directory = directory("once");
        let doorbell = Doorbell::bind(&directory, 7).expect("bind");
        let waker = Waker::new(&directory);
        let (id, pending) = (AtomicU64::new(7), AtomicU64::new(0));
        let seen = doorbell.current();
        waker.wake_entry(&id, &pending);
        assert_eq!(waker.wake_calls(), 1, "an idle subscriber costs one wake call");
        waker.wake_entry(&id, &pending);
        waker.wake_entry(&id, &pending);
        assert_eq!(waker.wake_calls(), 1, "a pending subscriber costs none");
        assert_eq!(doorbell.current(), seen.wrapping_add(1), "the word counted one ring");
        assert!(rung_since(&doorbell, seen));
        assert_eq!(pending.swap(0, Ordering::AcqRel), 1);
        waker.wake_entry(&id, &pending);
        assert_eq!(waker.wake_calls(), 2, "a subscriber that took its flag costs one again");
        assert_eq!(waker.wake(8), Woken::Gone, "no bell, no WaitSet");
        drop(doorbell);
        assert_eq!(waker.wake(7), Woken::Gone, "the bell goes with its WaitSet");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// Takes every sample of one subscriber.
    struct Drain(Subscriber);

    impl Dispatcher for Drain {
        fn on_event(&mut self, _attachment: AttachmentId) -> EventOutcome {
            match self.0.try_receive() {
                Ok(Some(_)) => EventOutcome::MoreWork,
                Ok(None) => EventOutcome::Drained,
                Err(cause) => EventOutcome::Fail(cause),
            }
        }

        fn on_interval(&mut self, _attachment: AttachmentId, _missed: u64) -> Progression {
            Progression::Continue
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
        let mut drain = Drain(subscriber);
        // The first turn takes the flag of anything sent before the run.
        let _ = waitset.run_for(8, Duration::ZERO, &mut drain);

        let before = transport.wake_calls();
        for sequence in 1..=5 {
            send(&publisher, 1, sequence).expect("a send");
        }
        assert_eq!(transport.wake_calls() - before, 1, "five sends to an idle subscriber");
        let _ = waitset.run_for(8, Duration::ZERO, &mut drain);
        send(&publisher, 1, 6).expect("a send");
        assert_eq!(transport.wake_calls() - before, 2, "the WaitSet took the flag");
    }

    /// A `WaitSet` that is closed is found by a sender that mapped its bell before: the
    /// sender stops ringing and forgets the mapping.
    #[test]
    fn a_bell_that_closed_after_it_was_mapped_is_gone_and_forgotten() {
        let directory = directory("closed");
        let doorbell = Doorbell::bind(&directory, 6).expect("bind");
        let waker = Waker::new(&directory);
        assert_eq!(waker.wake(6), Woken::Sent, "the first wake maps the bell");
        assert_eq!(super::locked(&waker.bells).len(), 1);
        doorbell.bell.set_closed(true);
        assert_eq!(waker.wake(6), Woken::Gone);
        assert!(super::locked(&waker.bells).is_empty(), "the mapping of a closed bell is dropped");
        assert_eq!(waker.wake_calls(), 1, "a closed bell is not rung");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A bell whose owner died without closing it: its file stays, its lock is gone.
    #[test]
    fn a_bell_nobody_holds_is_gone() {
        let directory = directory("dead");
        let path = bell_path(&directory, 4);
        let file = super::open_private(&path, true).expect("a bell file");
        file.set_len(hypha_sys::shm::page_size()).expect("size");
        drop(file);
        let waker = Waker::new(&directory);
        assert_eq!(waker.wake(4), Woken::Gone);
        assert_eq!(waker.wake_calls(), 0);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A wake that fails for another reason than a gone bell is counted, and the `WaitSet`
    /// is not taken for gone: here the bell directory is a file.
    #[test]
    fn a_wake_up_that_cannot_be_sent_is_counted_as_failed() {
        install();
        let directory = directory("failed");
        std::fs::remove_dir(directory.join("waitsets")).expect("remove");
        std::fs::write(directory.join("waitsets"), b"").expect("a file in its place");
        let waker = Waker::new(&directory);
        let before = failed_notifications();
        assert_eq!(waker.wake(9), Woken::Failed);
        assert!(failed_notifications() > before, "the failure is counted");
        assert!(logged(log::Level::Debug, "a wake-up of WaitSet 9 failed"));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A wake that fails lowers the pending flag again, so the next send tries once more and
    /// reaches the bell once it can be mapped. A bell that is gone keeps the flag raised.
    #[test]
    fn a_failed_wake_lowers_the_flag_and_the_next_send_tries_again() {
        let directory = directory("retry");
        std::fs::remove_dir(directory.join("waitsets")).expect("remove");
        std::fs::write(directory.join("waitsets"), b"").expect("a file in its place");
        let waker = Waker::new(&directory);
        let (id, pending) = (AtomicU64::new(8), AtomicU64::new(0));
        let before = failed_notifications();
        waker.wake_entry(&id, &pending);
        assert_eq!(pending.load(Ordering::Acquire), 0, "a failed wake leaves no flag");
        waker.wake_entry(&id, &pending);
        assert!(failed_notifications() >= before + 2, "each send tried and failed");
        assert_eq!(pending.load(Ordering::Acquire), 0);

        std::fs::remove_file(directory.join("waitsets")).expect("remove");
        std::fs::create_dir(directory.join("waitsets")).expect("the directory again");
        let doorbell = Doorbell::bind(&directory, 8).expect("bind");
        let seen = doorbell.current();
        waker.wake_entry(&id, &pending);
        assert_eq!(pending.load(Ordering::Acquire), 1, "the retry reached the bell");
        assert!(rung_since(&doorbell, seen));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A bell file shorter than a page cannot be mapped: the wake fails and is counted.
    #[test]
    fn a_bell_file_too_short_to_map_fails_the_wake() {
        let directory = directory("short");
        let doorbell = Doorbell::bind(&directory, 2).expect("bind");
        let path = bell_path(&directory, 2);
        std::fs::OpenOptions::new().write(true).open(&path).expect("open").set_len(8).expect("cut");
        let waker = Waker::new(&directory);
        let before = failed_notifications();
        assert_eq!(waker.wake(2), Woken::Failed);
        assert!(failed_notifications() > before);
        drop(doorbell);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    #[test]
    fn the_graph_event_bumps_its_epoch_and_rings_its_watchers() {
        let directory = directory("graph");
        let graph = Graph::open(&directory).expect("graph");
        let doorbell = Doorbell::bind(&directory, 3).expect("bind");
        let mark = graph.watch(3).expect("watch");
        let stale = graph.watch(4).expect("watch");
        let before = graph.epoch();
        let seen = doorbell.current();
        graph.notify(&Waker::new(&directory));
        assert_eq!(graph.epoch(), before + 1);
        assert!(rung_since(&doorbell, seen), "the watcher's bell was rung");
        assert!(!directory.join("graph.d/4").exists(), "a gone watcher loses its mark");
        drop((mark, stale));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A wake-up to a bell that is gone is counted as one that could not be sent, once.
    #[test]
    fn a_wake_that_finds_no_bell_is_counted_as_failed() {
        let directory = directory("gone");
        let waker = Waker::new(&directory);
        let (id, pending) = (AtomicU64::new(9), AtomicU64::new(0));
        let before = failed_notifications();
        waker.wake_entry(&id, &pending);
        assert_eq!(pending.load(Ordering::Acquire), 1, "the flag is raised either way");
        assert!(failed_notifications() > before);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// Two `WaitSet`s of one id cannot both own its bell: the second says so and gets code 32.
    #[test]
    fn a_bell_that_is_owned_cannot_be_bound_again() {
        install();
        let directory = directory("rebind");
        let first = Doorbell::bind(&directory, 5).expect("bind");
        let second = Doorbell::bind(&directory, 5);
        assert_eq!(second.err(), Some(hypha_core::port::PortError::Backend(32)));
        let line = format!("cannot bind {}", bell_path(&directory, 5).display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        drop(first);
        assert!(Doorbell::bind(&directory, 5).is_ok(), "the bell goes with its owner");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A file in the watchers' directory that is no id is no watcher.
    #[test]
    fn a_file_that_is_no_watcher_id_is_left_alone() {
        let directory = directory("foreign_mark");
        let graph = Graph::open(&directory).expect("graph");
        std::fs::write(directory.join("graph.d/README"), b"x").expect("write");
        let before = graph.epoch();
        graph.notify(&Waker::new(&directory));
        assert_eq!(graph.epoch(), before + 1);
        assert!(directory.join("graph.d/README").exists());
        std::fs::remove_dir_all(directory).expect("remove");
    }
}

//! Wake-ups (`docs/design/shm-transport.md` §7).
//!
//! A `WaitSet` owns one datagram socket, `waitsets/<id>.sock`. A sender writes one byte to
//! it; a socket that already holds a datagram refuses with `EAGAIN`, and the `WaitSet` wakes
//! anyway (SHM-W1). The graph event is an epoch in the file `graph` and the watcher marks in
//! `graph.d/`: a change bumps the epoch and wakes each watcher.

use std::ffi::OsStr;
use std::fs::{DirBuilder, File, Permissions};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt as _;
use std::os::unix::fs::{DirBuilderExt as _, PermissionsExt as _};
use std::os::unix::net::UnixDatagram;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hypha_core::port::PortError;
use hypha_sys::shm::AtomicMapping;

use crate::registry::{failed, open_private};

/// Wake-ups that could not be sent.
static FAILED_NOTIFICATIONS: AtomicU64 = AtomicU64::new(0);

/// How many wake-ups this process could not send: a datagram to a socket that is gone or
/// refused for another reason than a full queue. The data was sent; its reader learns of it
/// at its next wake-up or its 1 s backstop.
#[must_use]
pub fn failed_notifications() -> u64 {
    FAILED_NOTIFICATIONS.load(Ordering::Relaxed)
}

/// The socket path of `WaitSet` `id` in the domain `directory`.
pub(crate) fn socket_path(directory: &Path, id: u64) -> PathBuf {
    directory.join("waitsets").join(format!("{id}.sock"))
}

/// The directory of the graph event's watcher marks.
fn watchers(directory: &Path) -> PathBuf {
    directory.join("graph.d")
}

/// What a wake-up found.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Woken {
    /// The datagram is in the socket, or one already was.
    Sent,
    /// No socket is bound at the path: its `WaitSet` is gone.
    Gone,
    /// The send failed for another reason; counted.
    Failed,
}

/// Stack buffer size for a `waitsets/<id>.sock` path: Linux `sun_path` is 108 bytes.
const STACK_PATH_BYTES: usize = 128;

/// Format `prefix` + decimal `id` + `".sock"` into `buf` without heap allocation.
/// Returns the written byte length, or `None` when `buf` is too small.
fn format_socket_path(prefix: &[u8], id: u64, buf: &mut [u8]) -> Option<usize> {
    let mut digits = [0_u8; 20];
    let mut n = id;
    let mut d_len: usize = 0;
    loop {
        let digit = u8::try_from(n.checked_rem(10)?).ok()?;
        *digits.get_mut(d_len)? = b'0'.checked_add(digit)?;
        d_len = d_len.checked_add(1)?;
        n = n.checked_div(10)?;
        if n == 0 {
            break;
        }
    }
    let suffix = b".sock";
    let total = prefix.len().checked_add(d_len)?.checked_add(suffix.len())?;
    if total > buf.len() {
        return None;
    }
    let mut at: usize = 0;
    buf.get_mut(at..at.checked_add(prefix.len())?)?.copy_from_slice(prefix);
    at = at.checked_add(prefix.len())?;
    for step in 0..d_len {
        let rev = d_len.checked_sub(1)?.checked_sub(step)?;
        *buf.get_mut(at)? = *digits.get(rev)?;
        at = at.checked_add(1)?;
    }
    buf.get_mut(at..at.checked_add(suffix.len())?)?.copy_from_slice(suffix);
    Some(total)
}

/// The sending side of wake-ups: one unbound socket.
#[derive(Debug)]
pub(crate) struct Waker {
    socket: UnixDatagram,
    directory: PathBuf,
    /// Precomputed `<directory>/waitsets/` bytes so hot-path wake-ups allocate nothing (SHM-D3).
    socket_prefix: Box<[u8]>,
}

impl Waker {
    /// A waker for the domain in `directory`.
    ///
    /// # Errors
    /// [`PortError::Backend`] when no socket can be created.
    pub(crate) fn new(directory: &Path) -> Result<Self, PortError> {
        let socket = UnixDatagram::unbound()
            .map_err(|cause| failed("cannot create a wake socket", cause))?;
        socket.set_nonblocking(true).map_err(|cause| failed("cannot set a wake socket", cause))?;
        let mut prefix = directory.join("waitsets").into_os_string().into_encoded_bytes();
        prefix.push(b'/');
        Ok(Self {
            socket,
            directory: directory.to_path_buf(),
            socket_prefix: prefix.into_boxed_slice(),
        })
    }

    /// Wake `WaitSet` `id` (SHM-W1) without heap allocation on the data path (SHM-D3).
    pub(crate) fn wake(&self, id: u64) -> Woken {
        let mut buf = [0_u8; STACK_PATH_BYTES];
        let sent = if let Some(len) = format_socket_path(&self.socket_prefix, id, &mut buf)
            && let Some(bytes) = buf.get(..len)
        {
            self.socket.send_to(&[1], Path::new(OsStr::from_bytes(bytes)))
        } else {
            self.socket.send_to(&[1], socket_path(&self.directory, id))
        };
        match sent {
            Ok(_) => Woken::Sent,
            Err(cause) if cause.kind() == ErrorKind::WouldBlock => Woken::Sent,
            Err(cause)
                if matches!(cause.kind(), ErrorKind::NotFound | ErrorKind::ConnectionRefused) =>
            {
                Woken::Gone
            }
            Err(cause) => {
                FAILED_NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
                log::debug!(target: "hypha/transport", "hypha_shm: a wake-up of WaitSet {id} failed: {cause}");
                Woken::Failed
            }
        }
    }

    /// Wake a subscriber whose entry holds `waker` and `pending`: once, until its `WaitSet`
    /// takes the pending flag (SHM-W1).
    pub(crate) fn wake_entry(&self, waker: &AtomicU64, pending: &AtomicU64) {
        let id = waker.load(Ordering::Acquire);
        if id != 0 && pending.swap(1, Ordering::AcqRel) == 0 && self.wake(id) == Woken::Gone {
            FAILED_NOTIFICATIONS.fetch_add(1, Ordering::Relaxed);
        }
    }
}

/// The receiving side: a bound, non-blocking socket, removed on drop.
#[derive(Debug)]
pub(crate) struct Doorbell {
    socket: UnixDatagram,
    path: PathBuf,
}

impl Doorbell {
    /// Bind the socket of `WaitSet` `id`.
    ///
    /// # Errors
    /// [`PortError::Backend`] (32) when the socket cannot be bound.
    pub(crate) fn bind(directory: &Path, id: u64) -> Result<Self, PortError> {
        let path = socket_path(directory, id);
        let socket = UnixDatagram::bind(&path).map_err(|cause| {
            log::error!(target: "hypha/transport", "hypha_shm: cannot bind {}: {cause}", path.display());
            PortError::Backend(32)
        })?;
        let _ = std::fs::set_permissions(&path, Permissions::from_mode(0o600));
        socket.set_nonblocking(true).map_err(|_| PortError::Backend(32))?;
        Ok(Self { socket, path })
    }

    /// The socket.
    #[cfg(test)]
    pub(crate) const fn socket(&self) -> &UnixDatagram {
        &self.socket
    }

    /// Take every datagram the socket holds.
    pub(crate) fn drain(&self) {
        let mut byte = [0_u8; 1];
        while self.socket.recv(&mut byte).is_ok() {}
    }

    /// Wait until a datagram arrives or `timeout` passes; `None` waits without end.
    ///
    /// # Errors
    /// [`PortError::Backend`] (34) when the wait fails.
    pub(crate) fn wait(&self, timeout: Option<core::time::Duration>) -> Result<(), PortError> {
        use std::os::fd::AsFd as _;
        match hypha_sys::poll::wait_readable(self.socket.as_fd(), timeout) {
            Ok(_) => Ok(()),
            // COVERAGE: `ppoll` of one open socket fails only with ENOMEM or EFAULT (it
            // reports an interrupting signal as a wake, not an error), which no test can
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

    /// An endpoint came or went: bump the epoch and wake every watcher. A watcher whose
    /// socket is gone loses its mark.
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
                let _ = std::fs::remove_file(entry.path());
            }
        }
    }

    /// Watch the event with `WaitSet` `id`'s socket, until the mark drops.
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
        let _ = std::fs::remove_file(&self.path);
    }
}

#[cfg(test)]
#[expect(clippy::expect_used, reason = "a failed setup is a test failure")]
mod tests {
    use std::sync::atomic::{AtomicU64, Ordering};

    use super::{Doorbell, Graph, Waker, Woken, failed_notifications, format_socket_path};
    use crate::test_log::{install, logged};

    #[test]
    fn socket_path_formats_into_stack_buffer_without_allocation() {
        let mut buf = [0_u8; 64];
        let len = format_socket_path(b"/dev/shm/hypha/waitsets/", 0, &mut buf).expect("0");
        assert_eq!(buf.get(..len), Some(b"/dev/shm/hypha/waitsets/0.sock".as_slice()));
        let len = format_socket_path(b"/dev/shm/hypha/waitsets/", u64::MAX, &mut buf).expect("max");
        assert_eq!(
            buf.get(..len),
            Some(b"/dev/shm/hypha/waitsets/18446744073709551615.sock".as_slice())
        );
        let mut tiny = [0_u8; 8];
        assert!(format_socket_path(b"/dev/shm/", 1, &mut tiny).is_none());
        let mut exact = [0_u8; 7];
        assert_eq!(
            format_socket_path(b"/", 1, &mut exact),
            Some(7),
            "a path that fills the buffer"
        );
    }

    fn directory(label: &str) -> std::path::PathBuf {
        let directory =
            std::env::temp_dir().join(format!("hypha_shm_wake_{label}_{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&directory);
        std::fs::create_dir_all(directory.join("waitsets")).expect("create");
        directory
    }

    /// SHM-W1: one pending flag, one datagram; a full socket still wakes, a gone one says so.
    #[test]
    fn a_wake_is_sent_once_until_the_flag_is_taken() {
        let directory = directory("once");
        let doorbell = Doorbell::bind(&directory, 7).expect("bind");
        let waker = Waker::new(&directory).expect("waker");
        let (id, pending) = (AtomicU64::new(7), AtomicU64::new(0));
        waker.wake_entry(&id, &pending);
        waker.wake_entry(&id, &pending);
        let mut byte = [0_u8; 4];
        assert_eq!(doorbell.socket().recv(&mut byte).expect("one datagram"), 1);
        assert!(doorbell.socket().recv(&mut byte).is_err(), "the second wake sent nothing");
        assert_eq!(pending.swap(0, Ordering::AcqRel), 1);
        assert_eq!(waker.wake(8), Woken::Gone);
        drop(doorbell);
        assert_eq!(waker.wake(7), Woken::Gone, "the socket goes with its WaitSet");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A `WaitSet` that does not read fills its socket's queue: each further wake-up still
    /// counts as sent, since a datagram is already pending, and no failure is counted.
    /// Draining takes every datagram.
    #[test]
    fn a_full_socket_counts_as_woken_and_a_drain_empties_it() {
        let directory = directory("full");
        let doorbell = Doorbell::bind(&directory, 5).expect("bind");
        let waker = Waker::new(&directory).expect("waker");
        let before = super::failed_notifications();
        for _ in 0..10_000 {
            assert_eq!(waker.wake(5), Woken::Sent);
        }
        assert_eq!(super::failed_notifications(), before, "a full queue is no failure");
        doorbell.drain();
        let mut byte = [0_u8; 1];
        assert!(doorbell.socket().recv(&mut byte).is_err(), "the drain took every datagram");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A send that fails for another reason than a gone socket is counted, and the `WaitSet`
    /// is not taken for gone: here the socket directory is a file.
    #[test]
    fn a_wake_up_that_cannot_be_sent_is_counted_as_failed() {
        let directory = directory("failed");
        std::fs::remove_dir(directory.join("waitsets")).expect("remove");
        std::fs::write(directory.join("waitsets"), b"").expect("a file in its place");
        let waker = Waker::new(&directory).expect("waker");
        let before = super::failed_notifications();
        assert_eq!(waker.wake(9), Woken::Failed);
        assert!(super::failed_notifications() > before, "the failure is counted");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    #[test]
    fn the_graph_event_bumps_its_epoch_and_wakes_its_watchers() {
        let directory = directory("graph");
        let graph = Graph::open(&directory).expect("graph");
        let doorbell = Doorbell::bind(&directory, 3).expect("bind");
        let mark = graph.watch(3).expect("watch");
        let stale = graph.watch(4).expect("watch");
        let before = graph.epoch();
        graph.notify(&Waker::new(&directory).expect("waker"));
        assert_eq!(graph.epoch(), before + 1);
        doorbell.wait(Some(core::time::Duration::ZERO)).expect("wait");
        let mut byte = [0_u8; 1];
        assert!(doorbell.socket().recv(&mut byte).is_ok());
        assert!(!directory.join("graph.d/4").exists(), "a gone watcher loses its mark");
        drop((mark, stale));
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A wake-up to a socket that is gone is counted as one that could not be sent, once.
    #[test]
    fn a_wake_that_finds_no_socket_is_counted_as_failed() {
        let directory = directory("gone");
        let waker = Waker::new(&directory).expect("waker");
        let (id, pending) = (AtomicU64::new(9), AtomicU64::new(0));
        let before = failed_notifications();
        waker.wake_entry(&id, &pending);
        assert_eq!(pending.load(Ordering::Acquire), 1, "the flag is raised either way");
        assert!(failed_notifications() > before);
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A domain directory too long for a socket path is woken through the path on the heap,
    /// which the system refuses: the wake-up fails, is counted and says why at debug level.
    #[test]
    fn a_wake_through_a_path_too_long_for_a_socket_fails_and_is_counted() {
        install();
        let long = directory("long").join("d".repeat(130));
        let waker = Waker::new(&long).expect("waker");
        let before = failed_notifications();
        assert_eq!(waker.wake(7), Woken::Failed);
        assert!(failed_notifications() > before);
        assert!(logged(log::Level::Debug, "a wake-up of WaitSet 7 failed"));
        std::fs::remove_dir_all(long.parent().expect("parent")).expect("remove");
    }

    /// Two `WaitSet`s of one id cannot both bind it: the second says so and gets code 32.
    #[test]
    fn a_socket_that_is_bound_cannot_be_bound_again() {
        install();
        let directory = directory("rebind");
        let first = Doorbell::bind(&directory, 5).expect("bind");
        let second = Doorbell::bind(&directory, 5);
        assert_eq!(second.err(), Some(hypha_core::port::PortError::Backend(32)));
        let line = format!("cannot bind {}", super::socket_path(&directory, 5).display());
        assert!(logged(log::Level::Error, &line), "no line holds '{line}'");
        drop(first);
        assert!(Doorbell::bind(&directory, 5).is_ok(), "the socket goes with its owner");
        std::fs::remove_dir_all(directory).expect("remove");
    }

    /// A file in the watchers' directory that is no id is no watcher.
    #[test]
    fn a_file_that_is_no_watcher_id_is_left_alone() {
        let directory = directory("foreign_mark");
        let graph = Graph::open(&directory).expect("graph");
        std::fs::write(directory.join("graph.d/README"), b"x").expect("write");
        let before = graph.epoch();
        graph.notify(&Waker::new(&directory).expect("waker"));
        assert_eq!(graph.epoch(), before + 1);
        assert!(directory.join("graph.d/README").exists());
        std::fs::remove_dir_all(directory).expect("remove");
    }
}

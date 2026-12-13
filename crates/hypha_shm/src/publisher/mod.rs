//! The publisher endpoint and its loans (`docs/architecture/shm-transport.md` §6).
//!
//! A publisher owns one port for life: its entry in the stream's publisher table and its
//! files ([`chunks`]). A loan claims a free slot of an owned chunk of the current slot class
//! (SHM-P1); a send hands it to every admitted subscriber slot and pushes it on their rings
//! (SHM-R1..R4), then wakes their `WaitSet`s (SHM-W1). Before it delivers, the port takes the
//! changes of the subscriber table: a subscriber that left loses its unit (`SHM-K6`). A loan,
//! the graph event and the housekeeping tick admit the waiting subscribers (`SHM-K3`); a send
//! never admits, makes or releases a file.

use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};

use hypha_core::port::PortError;
use hypha_core::port::qos::MAX_PUBLISHERS;
use hypha_sys::shm::SlotMut;
use hypha_wire::frame::{MAX_PAYLOAD_LEN, TopicCode};

mod chunks;
mod loan;
pub use loan::Loan;

use crate::control::Control;
use crate::layout::subscriber_entry;
use crate::locked;
use crate::registry::{Access, Registry};
use crate::transport::Session;
use chunks::Port;
#[cfg(test)]
pub(crate) use chunks::{AFTER_MAKE, GROWTH_WAITS, SHRINK_RUNS};

/// What a publisher and its loans share.
#[derive(Debug)]
pub(crate) struct Shared {
    pub(crate) session: Arc<Session>,
    pub(crate) control: Arc<Control>,
    /// The port's id: its chunks are `p<id>.*`.
    pub(crate) port_id: u64,
    /// The port's entry in the publisher table.
    pub(crate) entry: usize,
    pub(crate) topic: String,
    pub(crate) topic_code: TopicCode,
    pub(crate) latched: bool,
    /// `None` for a growable publisher.
    pub(crate) max_payload: Option<usize>,
    pub(crate) max_loans: usize,
    loans: AtomicUsize,
    /// The port: its chunks, regions and subscriber states. Held for a claim, a delivery
    /// and the short steps of a growth, never while a file is made.
    port: Mutex<Port>,
    /// Held while files are made or released, so one growth runs at a time and the loans and
    /// sends of other threads go on with the chunks that exist.
    growth: Mutex<()>,
    /// Lets one warning of a refused admission through per minute.
    growth_warnings: hypha_time::Throttle,
    /// Lets one warning of a refused class growth through per minute.
    class_warnings: hypha_time::Throttle,
    /// Lets one line of a reservation lock another node held through per minute.
    busy_warnings: hypha_time::Throttle,
    pool_refusals: Mutex<hypha_core::port::RefusalEpisode>,
    pool_refusing: AtomicBool,
    /// After the port, so the record goes when the port is gone.
    _schema_release: crate::schema::SchemaRelease,
}

impl Shared {
    /// Report a queue that a push found corrupt and emptied (SHM-R5).
    fn report_queue(&self, intact: bool, index: usize) {
        if !intact {
            log::warn!(target: "hypha/transport",
                "hypha_shm: topic '{}': the queue of subscriber slot {index} held words no send or \
                 receive leaves, so another process of the domain wrote into it; it was emptied and \
                 its samples are lost", self.topic);
        }
    }

    /// Wake subscriber slot `index`'s `WaitSet`, if one watches it.
    fn wake(&self, index: usize) {
        let Some(words) = self.control.subscriber_words(index) else { return };
        if let (Some(waker), Some(pending)) =
            (words.get(subscriber_entry::WAKER), words.get(subscriber_entry::PENDING))
        {
            self.session.waker().wake_entry(waker, pending);
        }
    }

    /// The session's steady time, or `None` when its source fails: a timer then waits.
    fn now(&self) -> Option<u64> {
        self.session.steady_nanos().ok()
    }
}

/// Sends samples on one topic.
#[derive(Debug)]
pub struct Publisher {
    shared: Arc<Shared>,
}

/// The settings of a new publisher, resolved by the transport.
pub(crate) struct PublisherSettings {
    pub(crate) session: Arc<Session>,
    pub(crate) control: Arc<Control>,
    pub(crate) topic: String,
    pub(crate) latched: bool,
    pub(crate) max_payload: Option<usize>,
    pub(crate) initial_payload: usize,
    pub(crate) max_loans: usize,
}

impl Publisher {
    /// Create the publisher: its port's id and entry under the registry lock, then its base
    /// chunk, made and reserved with no lock held. `None` when the stream was removed
    /// meanwhile; the caller opens it again.
    ///
    /// With `held`, the write lock the caller opened the stream under, the entry is added
    /// under that lock.
    pub(crate) fn create(
        settings: PublisherSettings,
        schema_release: crate::schema::SchemaRelease,
        held: Option<Registry>,
    ) -> Result<Option<Self>, PortError> {
        let registry = match held {
            Some(registry) => registry,
            None => Registry::lock(settings.session.directory(), Access::Write)?,
        };
        let control = &settings.control;
        // The stream may have been removed and made again since it was opened (#743): its
        // table is then another file, and an entry added here would be listed by nobody.
        if !control.is_current() {
            return Ok(None);
        }
        let placed = registry.next_id().and_then(|id| {
            control
                .add_publisher(&registry, settings.session.node_id(), id)
                .map(|entry| (id, entry))
        });
        let (port_id, entry) = match placed {
            Ok(placed) => placed,
            Err(cause) => {
                if cause == PortError::ResourceLimit {
                    log::error!(target: "hypha/transport",
                        "hypha_shm: topic '{}' holds the {MAX_PUBLISHERS} publishers a topic admits; \
                         this publisher is refused", settings.topic);
                }
                control.remove_if_empty(&registry);
                return Err(cause);
            }
        };
        drop(registry);
        let port = match Port::open(&settings, port_id) {
            Ok(Some(port)) => port,
            other => {
                // Unlock before `schema_release` can drop: it takes the registry lock. A
                // stream removed under the base chunk (`Ok(None)`) is opened again by the
                // caller.
                if let Ok(registry) = Registry::lock(settings.session.directory(), Access::Write) {
                    control.set_publisher_state(&registry, entry, crate::layout::PortState::Free);
                    let _ = crate::chunk::remove_port_files(control.directory(), port_id);
                    control.remove_if_empty(&registry);
                }
                return other.map(|_| None);
            }
        };
        let shared = Shared {
            topic_code: TopicCode::of(&settings.topic),
            session: settings.session,
            control: settings.control,
            port_id,
            entry,
            topic: settings.topic,
            latched: settings.latched,
            max_payload: settings.max_payload,
            max_loans: settings.max_loans,
            loans: AtomicUsize::new(0),
            port: Mutex::new(port),
            growth: Mutex::new(()),
            growth_warnings: hypha_time::Throttle::new(chunks::WARNING_INTERVAL_NANOS),
            class_warnings: hypha_time::Throttle::new(chunks::WARNING_INTERVAL_NANOS),
            busy_warnings: hypha_time::Throttle::new(chunks::WARNING_INTERVAL_NANOS),
            pool_refusals: Mutex::new(hypha_core::port::RefusalEpisode::default()),
            pool_refusing: AtomicBool::new(false),
            _schema_release: schema_release,
        };
        Ok(Some(Self { shared: Arc::new(shared) }))
    }

    /// The largest message this publisher sends, or `None` for a growable publisher.
    #[must_use]
    pub fn max_payload(&self) -> Option<usize> {
        self.shared.max_payload
    }

    /// Borrow a buffer of `size` bytes to write a message into. The buffer holds zeros.
    ///
    /// # Errors
    /// [`PortError::TooLarge`] when `size` exceeds the payload capacity or what a frame's
    /// `payload_len` can say ([`MAX_PAYLOAD_LEN`]), [`PortError::PoolExhausted`] when no
    /// buffer is free, [`PortError::LoanLimit`] when this publisher's callers hold all its
    /// loans, [`PortError::ResourceLimit`] when `size` needs a larger slot class and its
    /// chunk cannot be made (a loan that fits the current class never fails for a growth).
    /// A publisher never waits for a slow subscriber.
    pub fn loan(&self, size: usize) -> Result<Loan, PortError> {
        let mut loan = self.loan_unwritten(size)?;
        loan.as_mut_bytes().fill(0);
        Ok(loan)
    }

    /// [`Self::loan`] without the zero fill: the bytes are those the slot held before, so
    /// the caller must write every byte it sends.
    ///
    /// # Errors
    /// As [`Self::loan`].
    pub fn loan_unwritten(&self, size: usize) -> Result<Loan, PortError> {
        let shared = &self.shared;
        let limit = shared.max_payload.map_or(MAX_PAYLOAD_LEN, |limit| limit.min(MAX_PAYLOAD_LEN));
        if size > limit {
            return Err(PortError::TooLarge { requested: size, limit });
        }
        if shared.loans.fetch_add(1, Ordering::AcqRel) >= shared.max_loans {
            shared.loans.fetch_sub(1, Ordering::AcqRel);
            return Err(PortError::LoanLimit);
        }
        let claimed = chunks::prepare_loan(shared, size).map(|()| {
            let mut port = locked(&shared.port);
            port.sync(shared);
            port.claim()
        });
        let claimed = match claimed {
            Ok(claimed) => claimed,
            Err(cause) => {
                shared.loans.fetch_sub(1, Ordering::AcqRel);
                return Err(cause);
            }
        };
        self.observe_refusal(claimed.is_none());
        let Some((serial, slot)) = claimed else {
            shared.loans.fetch_sub(1, Ordering::AcqRel);
            return Err(PortError::PoolExhausted);
        };
        Ok(Loan::new(Arc::clone(shared), serial, slot, size))
    }

    fn observe_refusal(&self, refused: bool) {
        let shared = &self.shared;
        let tracked = refused || shared.pool_refusing.load(Ordering::Relaxed);
        let persists = tracked && {
            shared.pool_refusing.store(refused, Ordering::Relaxed);
            locked(&shared.pool_refusals).observe(refused, std::time::Instant::now)
        };
        if persists {
            log::warn!(target: "hypha/transport",
                "hypha: topic '{}' refuses loans although this publisher is below its loan limit; its pool \
                 may be exhausted by slow subscribers or corrupted. If it persists, restart the node.",
                shared.topic);
        }
    }

    /// The number of live subscriber ports on this topic on this machine. A subscriber whose
    /// node is dead is not counted (#775).
    #[must_use]
    pub fn subscriber_count(&self) -> Option<usize> {
        Some(self.live_subscribers().count())
    }

    /// The live subscribers of this topic this publisher has not admitted: each waits for
    /// the unit its admission makes (shm-transport §6.5).
    #[must_use]
    pub fn waiting_subscribers(&self) -> usize {
        let admitted = self.shared.control.admitted(self.shared.entry);
        self.live_subscribers()
            .filter(|entry| {
                u32::try_from(entry.index)
                    .ok()
                    .and_then(|bit| 1_u64.checked_shl(bit))
                    .is_none_or(|bit| admitted & bit == 0)
            })
            .count()
    }

    /// The smallest queue among the live subscribers of this topic, or `None` when it has
    /// none (#775).
    #[must_use]
    pub fn min_subscriber_buffer(&self) -> Option<usize> {
        self.live_subscribers().map(|entry| entry.depth).min()
    }

    /// The subscriber entries of this topic whose node is alive.
    fn live_subscribers(&self) -> impl Iterator<Item = crate::control::SubscriberEntry> + '_ {
        let directory = self.shared.session.directory();
        self.shared.control.subscribers().filter(move |entry| {
            crate::registry::probe(directory, entry.node) == crate::registry::Liveness::Alive
        })
    }

    /// The topic this publisher sends on.
    #[must_use]
    pub fn topic(&self) -> &str {
        &self.shared.topic
    }

    /// The state the graph event reaches: it admits the subscribers that joined.
    pub(crate) fn shared(&self) -> &Arc<Shared> {
        &self.shared
    }
}

/// Admit the subscribers whose try is due, making the files they need, hand them a latched
/// sample, release what may go and probe the admitted subscribers' nodes: the graph event
/// and the housekeeping tick of the session.
pub(crate) fn on_graph_event(shared: &Shared) {
    chunks::tend(shared);
}

impl Drop for Shared {
    fn drop(&mut self) {
        match Registry::lock(self.session.directory(), Access::Write) {
            Ok(registry) => {
                self.control.set_publisher_state(
                    &registry,
                    self.entry,
                    crate::layout::PortState::Free,
                );
                if let Err(cause) =
                    crate::chunk::remove_port_files(self.control.directory(), self.port_id)
                {
                    log::warn!(target: "hypha/transport",
                        "hypha_shm: topic '{}': {cause}; it stays until `hypha clean`", self.topic);
                }
                // A stream made again at the path is another's: it is not removed.
                if !self.control.has_ports() && self.control.is_current() {
                    crate::registry::step();
                    let _ = std::fs::remove_dir_all(self.control.directory());
                }
            }
            Err(_) => log::warn!(target: "hypha/transport",
                "hypha_shm: the port of topic '{}' stays until `hypha clean`: the registry is locked",
                self.topic),
        }
        self.session.notify_graph();
    }
}

/// A loan's slot, claimed from the chunk of `serial`.
pub(crate) type Claimed = (u64, SlotMut);

#[cfg(test)]
mod tests;

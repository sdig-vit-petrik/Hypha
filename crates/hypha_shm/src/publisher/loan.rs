//! Publisher loan handle: writable payload buffer and send / rehome path.

use std::sync::Arc;
use std::sync::atomic::Ordering;

use hypha_core::port::PortError;
use hypha_sys::shm::SlotMut;
use hypha_wire::crc32c::crc32c;
use hypha_wire::frame::{FLAG_LATCHED, FrameHeader, FrameMetadata, seal_with_payload_crc};

use super::{Port, Shared};
use crate::locked;

/// A held loan has its slot until it is sent, which consumes it, and its size stays within
/// the slot; a loan without them is a broken invariant (#652), not an empty message.
const LOAN_INVARIANT: &str = "a held loan has no slot, or a size past its slot";

/// A slot lent to write a message into. The bytes are the message payload alone; its frame
/// header is written when the loan is sent.
#[derive(Debug)]
pub struct Loan {
    shared: Arc<Shared>,
    port: Arc<Port>,
    /// `None` once sent.
    slot: Option<SlotMut>,
    /// The bytes of the message: the loaned size, or less after [`Self::shrink`].
    used: usize,
}

impl Loan {
    pub(super) const fn new(
        shared: Arc<Shared>,
        port: Arc<Port>,
        slot: SlotMut,
        used: usize,
    ) -> Self {
        Self { shared, port, slot: Some(slot), used }
    }

    fn range(&self) -> core::ops::Range<usize> {
        FrameHeader::ENCODED_LEN..FrameHeader::ENCODED_LEN.saturating_add(self.used)
    }

    /// The bytes of the message currently in the buffer.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        let range = self.range();
        self.slot
            .as_ref()
            .and_then(|slot| slot.as_bytes().get(range))
            .unwrap_or_else(|| hypha_sys::fail_stop(LOAN_INVARIANT))
    }

    /// The bytes to write the message into.
    pub fn as_mut_bytes(&mut self) -> &mut [u8] {
        let range = self.range();
        self.slot
            .as_mut()
            .and_then(|slot| slot.as_mut_bytes().get_mut(range))
            .unwrap_or_else(|| hypha_sys::fail_stop(LOAN_INVARIANT))
    }

    /// How many bytes the message holds.
    #[must_use]
    pub fn len(&self) -> usize {
        self.used
    }

    /// True when the buffer holds nothing.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.used == 0
    }

    /// Shorten the message to its first `len` bytes before the send.
    ///
    /// # Errors
    /// [`PortError::TooLarge`] when `len` is longer than the message, which is unchanged.
    pub fn shrink(&mut self, len: usize) -> Result<(), PortError> {
        if len > self.used {
            return Err(PortError::TooLarge { requested: len, limit: self.used });
        }
        self.used = len;
        Ok(())
    }

    /// Seal the payload with `metadata` and `flags`, then send it, consuming the loan.
    /// Dropping the loan without sending returns the slot to the publisher.
    ///
    /// # Errors
    /// [`PortError::Disconnected`] for a loan already sent. [`PortError::PoolExhausted`] (or the
    /// error of reserving a slot) for a loan taken before a growth of the pool when the
    /// larger port has no slot to move it to; the frame is not sent.
    pub fn send_frame(self, metadata: FrameMetadata, flags: u32) -> Result<(), PortError> {
        self.send_frame_sequenced(metadata, flags, || metadata.sequence)
    }

    /// Seal and send the payload, assigning `metadata.sequence` via `next_sequence` at commit
    /// time inside the port's delivery lock right before pushing to subscriber rings (#743).
    ///
    /// The payload CRC-32C is computed once outside any lock and combined with the header CRC
    /// inside the lock (`seal_with_payload_crc`), so concurrent threads sending on one
    /// publisher always push frames in strict sequence order without serializing payload
    /// checksumming. `next_sequence` is not called if the port retired and the rehome fails.
    ///
    /// # Errors
    /// As [`Self::send_frame`].
    pub fn send_frame_sequenced(
        mut self,
        metadata: FrameMetadata,
        flags: u32,
        mut next_sequence: impl FnMut() -> u64,
    ) -> Result<(), PortError> {
        let flags = if self.shared.latched { flags | FLAG_LATCHED } else { flags };
        let payload_len = self.used;
        let payload_crc = crc32c(self.as_bytes());
        let mut slot = self.slot.take().ok_or(PortError::Disconnected)?;
        let mut port = Arc::clone(&self.port);
        loop {
            let Err(refused) = port.deliver(&self.shared, slot, || {
                let sequenced = FrameMetadata { sequence: next_sequence(), ..metadata };
                seal_with_payload_crc(
                    self.shared.topic_code,
                    sequenced,
                    flags,
                    payload_len,
                    payload_crc,
                )
            }) else {
                return Ok(());
            };
            (port, slot) = self.rehome(&port, refused)?;
        }
    }

    /// Move the payload bytes in `slot` of the retired `port` to a slot of the current port,
    /// and free the old slot. A growth can retire the port of a loan that is out; the frame
    /// goes out behind those sent on the current port, as it was sent. The pool of a port
    /// holds every loan the publisher may have out, so a slot is free unless subscribers
    /// hold more than they may borrow.
    fn rehome(&self, port: &Port, old: SlotMut) -> Result<(Arc<Port>, SlotMut), PortError> {
        let current = Arc::clone(&locked(&self.shared.ports).current);
        let claimed = current.claim(&self.shared);
        let payload_range = self.range();
        let sealed = payload_range.end;
        let moved = match claimed {
            Ok(Some(mut new)) => {
                let copied = old
                    .as_bytes()
                    .get(payload_range.clone())
                    .zip(new.as_mut_bytes().get_mut(payload_range));
                if let Some((from, to)) = copied {
                    to.copy_from_slice(from);
                    Ok(new)
                } else {
                    // A growth only enlarges the slots, so this is a slot that lost its size.
                    let (limit, index) = (new.as_bytes().len(), new.index());
                    drop(new);
                    current.release(index);
                    Err(PortError::TooLarge { requested: sealed, limit })
                }
            }
            Ok(None) => Err(PortError::PoolExhausted),
            Err(cause) => Err(cause),
        };
        let index = old.index();
        drop(old);
        port.release(index);
        moved.map(|new| (current, new))
    }
}

impl Drop for Loan {
    fn drop(&mut self) {
        if let Some(slot) = self.slot.take() {
            let index = slot.index();
            drop(slot);
            self.port.release(index);
        }
        self.shared.loans.fetch_sub(1, Ordering::AcqRel);
    }
}

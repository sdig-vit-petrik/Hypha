//! Kani proofs of the stored frame header and of the reader's bounds, for every input up
//! to the sizes below (`scripts/kani.sh`). The CRC is not covered: its hardware kernels
//! are intrinsics Kani does not model, and the fuzz targets reach it.

use crate::codec::Reader;
use crate::frame::{FrameHeader, FrameMetadata, message_bytes};

/// The longest buffer a reader proof reads: room for two `u64` and a short string.
const READ_BUFFER: usize = 20;

fn any_header() -> FrameHeader {
    FrameHeader {
        magic: kani::any(),
        flags: kani::any(),
        metadata: FrameMetadata {
            schema_hash: kani::any(),
            publisher_id: kani::any(),
            sequence: kani::any(),
            transport_sent_nanos: kani::any(),
            framework_sent_nanos: kani::any(),
        },
        payload_len: kani::any(),
        crc: kani::any(),
    }
}

/// The first `len` bytes of `bytes`, for any `len` up to its size.
fn any_prefix<const N: usize>(bytes: &[u8; N]) -> &[u8] {
    let len: usize = kani::any();
    kani::assume(len <= N);
    bytes.get(..len).unwrap_or_default()
}

/// Every header reads back as it was written.
#[kani::proof]
fn header_round_trips() {
    let header = any_header();
    let mut stored = [0_u8; FrameHeader::ENCODED_LEN];
    header.write_to(&mut stored);
    assert_eq!(FrameHeader::read_from(&stored), header);
}

/// Writing to and reading from a buffer of any length never panics, and a buffer too
/// short for the whole header reads its last field, `payload_len`, as zero.
#[kani::proof]
fn short_header_buffers_are_total() {
    let header = any_header();
    let mut out = [0_u8; FrameHeader::ENCODED_LEN];
    let len: usize = kani::any();
    kani::assume(len <= FrameHeader::ENCODED_LEN);
    header.write_to(out.get_mut(..len).unwrap_or_default());

    let bytes: [u8; FrameHeader::ENCODED_LEN] = kani::any();
    let prefix = any_prefix(&bytes);
    let read = FrameHeader::read_from(prefix);
    if prefix.len() < FrameHeader::ENCODED_LEN {
        assert_eq!(read.payload_len, 0);
    }
}

/// The message bytes are the first `payload_len` bytes of the slice, or none when the
/// slice is shorter.
#[kani::proof]
fn message_bytes_stay_in_the_slice() {
    let header = any_header();
    let bytes: [u8; 8] = kani::any();
    let slice = any_prefix(&bytes);
    let message = message_bytes(&header, slice);
    let fits = usize::try_from(header.payload_len).is_ok_and(|len| len <= slice.len());
    if fits {
        assert_eq!(usize::try_from(header.payload_len).ok(), Some(message.len()));
    } else {
        assert!(message.is_empty());
    }
}

/// Three reads of any kind and any claimed length never panic and never move the cursor
/// past the buffer, and a refused read leaves the cursor where it was.
#[kani::proof]
#[kani::unwind(25)]
fn reader_stays_in_the_buffer() {
    let bytes: [u8; READ_BUFFER] = kani::any();
    let buffer = any_prefix(&bytes);
    let mut reader = Reader::new(buffer);
    for _ in 0..3 {
        let before = reader.position();
        let refused = match kani::any::<u8>() % 6 {
            0 => reader.read_bytes(kani::any()).is_err(),
            1 => reader.read_u32().is_err(),
            2 => reader.read_u64().is_err(),
            3 => reader.read_string().is_err(),
            4 => reader.read_array_len_bounded(kani::any()).is_err(),
            _ => reader.read_time().is_err(),
        };
        assert!(reader.position() <= buffer.len());
        assert_eq!(reader.remaining(), buffer.len().saturating_sub(reader.position()));
        if refused {
            assert_eq!(reader.position(), before);
        }
    }
}

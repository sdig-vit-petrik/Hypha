//! IEEE 802.3 CRC-32, the checksum of the TRDP header FCS and of the fieldbus gateway's
//! `Fcs32` integrity hook.
//!
//! Reflected polynomial `0xEDB8_8320` (`0x04C1_1DB7` unreflected), initial register
//! `0xFFFF_FFFF`, input and output reflected, final XOR `0xFFFF_FFFF`. The check value
//! over ASCII `123456789` is `0xCBF4_3926`. A byte-wise table, generated at compile time:
//! a dataset of a fieldbus is at most a few kilobytes.

/// Reflected generator polynomial of the IEEE 802.3 CRC-32.
const POLY: u32 = 0xEDB8_8320;

/// The 256-entry lookup table of the reflected polynomial.
const TABLE: [u32; 256] = make_table();

#[expect(clippy::indexing_slicing, reason = "compile-time generation of a fixed 256-entry table")]
const fn make_table() -> [u32; 256] {
    let mut table = [0_u32; 256];
    let mut i = 0_u32;
    while i < 256 {
        let mut crc = i;
        let mut bit = 0_u8;
        while bit < 8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ POLY } else { crc >> 1 };
            bit = bit.wrapping_add(1);
        }
        table[i as usize] = crc;
        i = i.wrapping_add(1);
    }
    table
}

/// The IEEE 802.3 CRC-32 of `bytes`.
#[must_use]
pub fn crc32(bytes: &[u8]) -> u32 {
    crc32_parts(&[bytes])
}

/// The IEEE 802.3 CRC-32 of the bytes of `parts`, one after the other.
#[must_use]
pub fn crc32_parts(parts: &[&[u8]]) -> u32 {
    !parts.iter().flat_map(|part| part.iter()).fold(0xFFFF_FFFF_u32, |state, &byte| {
        let [index, ..] = (state ^ u32::from(byte)).to_le_bytes();
        (state >> 8) ^ TABLE.get(usize::from(index)).copied().unwrap_or(0)
    })
}

#[cfg(test)]
mod tests {
    use super::{TABLE, crc32, crc32_parts, make_table};

    #[test]
    fn the_table_is_rebuilt_at_run_time_to_the_same_values() {
        assert_eq!(make_table(), TABLE);
        assert_eq!(TABLE.get(1).copied(), Some(0x7707_3096));
    }

    #[test]
    fn known_vectors_give_their_published_values() {
        let cases: [(&[u8], u32); 4] = [
            (b"", 0),
            (b"123456789", 0xCBF4_3926),
            (b"a", 0xE8B7_BE43),
            (b"The quick brown fox jumps over the lazy dog", 0x414F_A339),
        ];
        for (bytes, expected) in cases {
            assert_eq!(crc32(bytes), expected, "{bytes:?}");
            let (head, tail) = bytes.split_at(bytes.len() / 2);
            assert_eq!(crc32_parts(&[head, tail]), expected, "{bytes:?} in two parts");
        }
    }

    /// A TRDP process-data header (IEC 61375-2-3): the FCS is the CRC-32 of the first 36
    /// bytes, written little-endian into the last four. Header of comId 1001, sequence 1,
    /// version 0x0100, type `Pd`, dataset length 16, every other field zero. The value comes from an independent implementation (zlib).
    #[test]
    fn a_trdp_header_carries_the_crc_of_its_first_36_bytes() {
        let mut header = [0_u8; 40];
        let fields: [(usize, &[u8]); 4] = [
            (0, &1_u32.to_be_bytes()),
            (4, &0x0100_u16.to_be_bytes()),
            (6, b"Pd"),
            (8, &1001_u32.to_be_bytes()),
        ];
        for (at, bytes) in fields {
            let end = at.checked_add(bytes.len()).unwrap_or(at);
            if let Some(slot) = header.get_mut(at..end) {
                slot.copy_from_slice(bytes);
            }
        }
        if let Some(slot) = header.get_mut(20..24) {
            slot.copy_from_slice(&16_u32.to_be_bytes());
        }
        let body = header.get(..36).unwrap_or_default();
        let fcs = crc32(body);
        assert_eq!(fcs, 0x5B75_0187);
        if let Some(slot) = header.get_mut(36..40) {
            slot.copy_from_slice(&fcs.to_le_bytes());
        }
        // The residue property of the reflected CRC: over the header with its FCS, the
        // register ends at the fixed residue 0x2144DF1C (complemented: 0xDEBB20E3).
        assert_eq!(crc32(&header), 0x2144_DF1C);
    }
}

//! IEEE 802.3 CRC-32, the checksum of the TRDP header FCS and of the fieldbus gateway's
//! `Fcs32` integrity hook.
//!
//! Reflected polynomial `0xEDB8_8320` (`0x04C1_1DB7` unreflected), initial register
//! `0xFFFF_FFFF`, input and output reflected, final XOR `0xFFFF_FFFF`. The check value
//! over ASCII `123456789` is `0xCBF4_3926`. Slicing-by-8 lookup tables, generated at
//! compile time, keep large TRDP/UDP datasets in the sub-microsecond range with zero
//! `unsafe`.

/// Reflected generator polynomial of the IEEE 802.3 CRC-32.
const POLY: u32 = 0xEDB8_8320;

/// Slicing-by-8 lookup tables: `TABLES[0]` is the standard byte-wise table; `TABLES[k]`
/// advances by `k + 1` bytes.
const TABLES: [[u32; 256]; 8] = make_tables();

#[expect(
    clippy::indexing_slicing,
    clippy::as_conversions,
    reason = "compile-time generation of fixed 8x256 CRC tables; indices are 0..256"
)]
const fn make_tables() -> [[u32; 256]; 8] {
    let mut tables = [[0_u32; 256]; 8];
    let mut i = 0_u32;
    while i < 256 {
        let mut crc = i;
        let mut bit = 0_u8;
        while bit < 8 {
            crc = if crc & 1 != 0 { (crc >> 1) ^ POLY } else { crc >> 1 };
            bit = bit.wrapping_add(1);
        }
        tables[0][i as usize] = crc;
        i = i.wrapping_add(1);
    }
    let mut t = 1_usize;
    while t < 8 {
        let mut idx = 0_usize;
        while idx < 256 {
            let prev = tables[t.wrapping_sub(1)][idx];
            tables[t][idx] = (prev >> 8) ^ tables[0][(prev & 0xFF) as usize];
            idx = idx.wrapping_add(1);
        }
        t = t.wrapping_add(1);
    }
    tables
}

#[inline]
fn entry(table: &[u32; 256], index: u8) -> u32 {
    #[expect(clippy::indexing_slicing, reason = "u8 index is always in 0..256")]
    table[usize::from(index)]
}

#[inline]
fn update(mut state: u32, bytes: &[u8]) -> u32 {
    let mut chunks = bytes.chunks_exact(8);
    for chunk in &mut chunks {
        if let &[b0, b1, b2, b3, b4, b5, b6, b7] = chunk {
            let low = state ^ u32::from_le_bytes([b0, b1, b2, b3]);
            let [l0, l1, l2, l3] = low.to_le_bytes();
            state = entry(&TABLES[7], l0)
                ^ entry(&TABLES[6], l1)
                ^ entry(&TABLES[5], l2)
                ^ entry(&TABLES[4], l3)
                ^ entry(&TABLES[3], b4)
                ^ entry(&TABLES[2], b5)
                ^ entry(&TABLES[1], b6)
                ^ entry(&TABLES[0], b7);
        }
    }
    for &byte in chunks.remainder() {
        let [index, ..] = (state ^ u32::from(byte)).to_le_bytes();
        state = (state >> 8) ^ entry(&TABLES[0], index);
    }
    state
}

/// The IEEE 802.3 CRC-32 of `bytes`.
#[must_use]
pub fn crc32(bytes: &[u8]) -> u32 {
    !update(0xFFFF_FFFF_u32, bytes)
}

/// The IEEE 802.3 CRC-32 of the bytes of `parts`, one after the other.
#[must_use]
pub fn crc32_parts(parts: &[&[u8]]) -> u32 {
    !parts.iter().fold(0xFFFF_FFFF_u32, |state, part| update(state, part))
}

#[cfg(test)]
mod tests {
    use super::{TABLES, crc32, crc32_parts, make_tables};

    #[test]
    fn the_table_is_rebuilt_at_run_time_to_the_same_values() {
        assert_eq!(make_tables(), TABLES);
        assert_eq!(TABLES[0].get(1).copied(), Some(0x7707_3096));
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

//! Safe-Rust slice-by-8 CRC-32C fallback.
//!
//! All eight 256-entry lookup tables are generated at compile time from [`super::POLY`],
//! avoiding hand-maintained magic tables.

use super::POLY;

/// Compile-time slice-by-8 tables for reflected CRC-32C.
const TABLES: [[u32; 256]; 8] = make_tables();

#[expect(
    clippy::indexing_slicing,
    clippy::as_conversions,
    reason = "compile-time generation of fixed 8x256 lookup tables; indices are 0..256"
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
        let mut j = 0_usize;
        while j < 256 {
            let prev = tables[t.wrapping_sub(1)][j];
            tables[t][j] = (prev >> 8) ^ tables[0][(prev & 0xFF) as usize];
            j = j.wrapping_add(1);
        }
        t = t.wrapping_add(1);
    }
    tables
}

#[inline]
fn lookup(table: &[u32; 256], byte: u8) -> u32 {
    table.get(usize::from(byte)).copied().unwrap_or(0)
}

/// Update raw (complemented) CRC-32C register `state` over `bytes`.
#[must_use]
pub(super) fn update_raw(mut state: u32, bytes: &[u8]) -> u32 {
    let [t0, t1, t2, t3, t4, t5, t6, t7] = &TABLES;
    let (chunks, remainder) = bytes.as_chunks::<8>();
    for chunk in chunks {
        let [b0, b1, b2, b3, b4, b5, b6, b7] = *chunk;
        let lo = u32::from_le_bytes([b0, b1, b2, b3]) ^ state;
        let [l0, l1, l2, l3] = lo.to_le_bytes();
        state = lookup(t7, l0)
            ^ lookup(t6, l1)
            ^ lookup(t5, l2)
            ^ lookup(t4, l3)
            ^ lookup(t3, b4)
            ^ lookup(t2, b5)
            ^ lookup(t1, b6)
            ^ lookup(t0, b7);
    }
    for &byte in remainder {
        let [index, ..] = (state ^ u32::from(byte)).to_le_bytes();
        state = (state >> 8) ^ lookup(t0, index);
    }
    state
}

#[cfg(test)]
mod tests {
    use super::{TABLES, make_tables, update_raw};

    #[test]
    fn the_tables_are_rebuilt_at_run_time_to_the_same_values() {
        assert_eq!(make_tables(), TABLES);
    }

    #[test]
    fn the_first_table_holds_the_known_entries_of_the_castagnoli_polynomial() {
        let [first, ..] = make_tables();
        assert_eq!(first.first().copied(), Some(0));
        assert_eq!(first.get(1).copied(), Some(0xF26B_8303));
        assert_eq!(first.get(255).copied(), Some(0xAD7D_5351));
    }

    #[test]
    fn each_table_advances_the_one_before_it_by_a_zero_byte() {
        let tables = make_tables();
        for (earlier, later) in tables.iter().zip(tables.iter().skip(1)) {
            for (prev, next) in earlier.iter().zip(later) {
                let [index, ..] = prev.to_le_bytes();
                let low = tables.first().and_then(|t0| t0.get(usize::from(index)));
                assert_eq!(*next, (prev >> 8) ^ low.copied().unwrap_or(0));
            }
        }
    }

    #[test]
    fn the_check_string_has_the_published_value() {
        assert_eq!(!update_raw(!0, b"123456789"), 0xE306_9283);
    }
}

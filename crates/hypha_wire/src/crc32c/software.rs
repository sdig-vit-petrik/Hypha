//! Safe-Rust slice-by-8 CRC-32C fallback.
//!
//! All eight 256-entry lookup tables are generated at compile time from [`super::POLY`],
//! avoiding hand-maintained magic tables.

use super::POLY;

/// Compile-time slice-by-8 tables for reflected CRC-32C.
const TABLES: [[u32; 256]; 8] = make_tables();

#[expect(clippy::indexing_slicing, reason = "compile-time generation of fixed 8x256 lookup tables")]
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

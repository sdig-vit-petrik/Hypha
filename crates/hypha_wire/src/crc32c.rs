//! CRC-32C (Castagnoli / iSCSI) checksum with runtime hardware dispatch and a safe
//! software fallback.
//!
//! The wire format uses standard CRC-32C (reflected polynomial `0x82F6_3B78`, initial
//! register `0xFFFF_FFFF`, final XOR `0xFFFF_FFFF`). All folding constants are derived
//! at compile time from the polynomial in [`gf2`].

mod software;

#[cfg(all(target_arch = "aarch64", not(miri)))]
mod aarch64;

#[cfg(all(target_arch = "x86_64", not(miri)))]
mod x86_64;

/// Reflected generator polynomial of CRC-32C (Castagnoli).
pub(crate) const POLY: u32 = 0x82F6_3B78;

/// GF(2) arithmetic modulo [`POLY`] in reflected bit order.
///
/// In reflected bit order, bit 31 represents $x^0$ and bit 0 represents $x^{31}$.
/// Advancing a raw CRC register by $N$ zero bytes equals multiplying it by
/// $x^{8N} \bmod P(x)$. Used by [`crc32c_combine`] and the hardware folding kernels.
pub(crate) mod gf2 {
    use super::POLY;

    /// Multiply reflected polynomial `r` by $x \bmod P(x)$.
    #[must_use]
    pub(crate) const fn mul_x(r: u32) -> u32 {
        if r & 1 != 0 { (r >> 1) ^ POLY } else { r >> 1 }
    }

    /// Multiply reflected polynomials `a` and `b` modulo $P(x)$.
    #[must_use]
    pub(crate) const fn mul_mod(a: u32, b: u32) -> u32 {
        let mut acc = 0_u32;
        let mut cur = b;
        let mut bit = 0x8000_0000_u32;
        while bit != 0 {
            if a & bit != 0 {
                acc ^= cur;
            }
            cur = mul_x(cur);
            bit >>= 1;
        }
        acc
    }

    /// Compute $x^n \bmod P(x)$ in reflected bit order.
    #[must_use]
    pub(crate) const fn xnmodp(mut n: u64) -> u32 {
        let mut res = 0x8000_0000_u32; // x^0
        let mut base = mul_x(res); // x^1
        while n > 0 {
            if n & 1 != 0 {
                res = mul_mod(res, base);
            }
            base = mul_mod(base, base);
            n >>= 1;
        }
        res
    }

    /// Compile-time 128-bit carry-less folding constants `(k_lo, k_hi)` for folding a
    /// 16-byte lane forward by `dist_bytes` bytes (requires `dist_bytes >= 5`).
    ///
    /// For a 16-byte little-endian vector `[lo, hi]`, `clmul(lo, k_lo) ^ clmul(hi, k_hi)`
    /// is congruent to the 16 bytes shifted forward by `dist_bytes` bytes modulo $P(x)$.
    #[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
    #[must_use]
    #[expect(clippy::as_conversions, reason = "const fn widening u32 to u64")]
    pub(crate) const fn fold_constants(dist_bytes: u64) -> (u64, u64) {
        let bits = dist_bytes.wrapping_mul(8);
        let k_lo = xnmodp(bits.wrapping_add(31)) as u64;
        let k_hi = xnmodp(bits.wrapping_sub(33)) as u64;
        (k_lo, k_hi)
    }
}

/// 128-bit folding constants and power-of-two shift constants used by the hardware
/// carry-less multiplication kernels.
#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
pub(crate) mod constants {
    use super::gf2::{fold_constants, xnmodp};

    pub(crate) const FOLD_16: (u64, u64) = fold_constants(16);
    pub(crate) const FOLD_32: (u64, u64) = fold_constants(32);
    pub(crate) const FOLD_64: (u64, u64) = fold_constants(64);
    pub(crate) const FOLD_128: (u64, u64) = fold_constants(128);

    /// Bytes processed per iteration by the 8-way carry-less folding region.
    pub(crate) const PMULL_STRIDE: usize = 128;
    /// Bytes processed per iteration by each of the 4 parallel hardware CRC lanes.
    ///
    /// 8-way PMULL (128 B) paired with 4 x 16 B CRC32 (64 B) matches the 2:1 throughput
    /// ratio of two 128-bit PMULL pipes alongside one 64-bit CRC32 pipe.
    pub(crate) const CRC_LANE_STRIDE: usize = 16;
    /// Total bytes processed per iteration by the fused loop (`128 + 4 * 16 = 192`).
    pub(crate) const FUSED_STEP: usize = PMULL_STRIDE + 4 * CRC_LANE_STRIDE;

    /// `SHIFT_POW2[i] = x^(8 * CRC_LANE_STRIDE * 2^i - 33) mod P(x)` so that a single
    /// hardware carry-less multiply + 64-bit CRC instruction advances a raw CRC register
    /// by `CRC_LANE_STRIDE * 2^i` zero bytes. Covers buffers up to > 100 GiB.
    pub(crate) const SHIFT_POW2: [u32; 32] = make_shift_pow2();

    #[expect(
        clippy::indexing_slicing,
        clippy::as_conversions,
        reason = "compile-time generation of fixed 32-entry shift table; i is 0..32 and stride is 16"
    )]
    const fn make_shift_pow2() -> [u32; 32] {
        let mut table = [0_u32; 32];
        let mut i = 0_u32;
        while i < 32 {
            let bits = (CRC_LANE_STRIDE as u64).wrapping_mul(8).wrapping_shl(i);
            table[i as usize] = xnmodp(bits.wrapping_sub(33));
            i = i.wrapping_add(1);
        }
        table
    }

    #[cfg(test)]
    mod tests {
        use super::{FOLD_16, FOLD_32, FOLD_64, FOLD_128, SHIFT_POW2, make_shift_pow2};
        use crate::crc32c::gf2::xnmodp;

        #[test]
        fn the_shift_table_is_rebuilt_at_run_time_to_the_same_values() {
            let table = make_shift_pow2();
            assert_eq!(table, SHIFT_POW2);
            // Entry `i` advances a register by `16 * 2^i` bytes: the first four are the
            // second constant of the folds by 16, 32, 64 and 128 bytes.
            let [a, b, c, d, ..] = table.map(u64::from);
            assert_eq!([a, b, c, d], [FOLD_16.1, FOLD_32.1, FOLD_64.1, FOLD_128.1]);
            // The last entry is the widest shift: `16 * 2^31` bytes, which is 2^38 bits.
            let last_bits = 1_u64.wrapping_shl(38);
            assert_eq!(table.last().copied(), Some(xnmodp(last_bits.wrapping_sub(33))));
        }
    }
}

/// Compute the CRC-32C checksum of `bytes`.
#[must_use]
pub fn crc32c(bytes: &[u8]) -> u32 {
    crc32c_append(0, bytes)
}

/// Continue a CRC-32C checksum `crc` over additional `bytes`.
#[must_use]
pub fn crc32c_append(crc: u32, bytes: &[u8]) -> u32 {
    !update_raw(!crc, bytes)
}

/// Combine `crc1` (CRC-32C of prefix `A`) and `crc2` (`crc32c(B)` for a suffix `B` of
/// `len2` bytes) into `crc32c_append(crc1, B)` without re-reading `B`.
#[must_use]
pub fn crc32c_combine(crc1: u32, crc2: u32, len2: usize) -> u32 {
    if len2 == 0 {
        return crc1 ^ crc2;
    }
    let shift = gf2::xnmodp(u64::try_from(len2).unwrap_or(u64::MAX).wrapping_mul(8));
    gf2::mul_mod(crc1, shift) ^ crc2
}

/// Selectable implementation backends on the current host, exposed for equivalence tests.
#[doc(hidden)]
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Backend {
    /// Safe-Rust slice-by-8 table fallback.
    Software,
    /// Hardware CRC-32C instructions without carry-less multiplication folding.
    #[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
    HardwareCrc,
    /// Hardware CRC-32C fused with carry-less multiplication (PMULL / PCLMULQDQ).
    #[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
    HardwareFused,
    /// Hardware CRC-32C fused with PMULL and SHA3 `EOR3` three-way XOR.
    #[cfg(all(target_arch = "aarch64", not(miri)))]
    HardwareFusedEor3,
}

/// Compute CRC-32C using an explicit [`Backend`], or `None` if the host CPU does not
/// support it. Used by tests to verify every path on the current machine.
#[doc(hidden)]
#[must_use]
pub fn crc32c_with_backend(backend: Backend, crc: u32, bytes: &[u8]) -> Option<u32> {
    let state = !crc;
    let next = match backend {
        Backend::Software => software::update_raw(state, bytes),
        #[cfg(all(target_arch = "aarch64", not(miri)))]
        Backend::HardwareCrc => aarch64::try_crc_only(state, bytes)?,
        #[cfg(all(target_arch = "aarch64", not(miri)))]
        Backend::HardwareFused => aarch64::try_fused(state, bytes)?,
        #[cfg(all(target_arch = "aarch64", not(miri)))]
        Backend::HardwareFusedEor3 => aarch64::try_fused_eor3(state, bytes)?,
        #[cfg(all(target_arch = "x86_64", not(miri)))]
        Backend::HardwareCrc => x86_64::try_crc_only(state, bytes)?,
        #[cfg(all(target_arch = "x86_64", not(miri)))]
        Backend::HardwareFused => x86_64::try_fused(state, bytes)?,
    };
    Some(!next)
}

#[cfg(all(target_arch = "aarch64", not(miri)))]
fn update_raw(state: u32, bytes: &[u8]) -> u32 {
    aarch64::update_raw(state, bytes)
}

#[cfg(all(target_arch = "x86_64", not(miri)))]
fn update_raw(state: u32, bytes: &[u8]) -> u32 {
    x86_64::update_raw(state, bytes)
}

#[cfg(not(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri))))]
fn update_raw(state: u32, bytes: &[u8]) -> u32 {
    software::update_raw(state, bytes)
}

#[cfg(all(test, any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
mod tests {
    use super::gf2::{fold_constants, mul_mod, mul_x, xnmodp};
    use super::{POLY, software};

    /// The register of bit `x^0`: the multiplicative identity in reflected bit order.
    const ONE: u32 = 0x8000_0000;

    #[test]
    fn multiplying_by_x_shifts_and_reduces_in_reflected_order() {
        assert_eq!(mul_x(ONE), 0x4000_0000);
        // `x^31` times `x` is `x^32`, which is the polynomial without its leading term.
        assert_eq!(mul_x(1), POLY);
        assert_eq!(mul_x(0), 0);
    }

    #[test]
    fn powers_of_x_agree_with_repeated_multiplication() {
        let mut power = ONE;
        for n in 0..200_u64 {
            assert_eq!(xnmodp(n), power, "x^{n}");
            power = mul_x(power);
        }
        assert_eq!(xnmodp(32), POLY);
    }

    #[test]
    fn the_product_of_powers_is_the_power_of_the_sum() {
        for (a, b) in [(0_u64, 7_u64), (31, 33), (95, 159), (512, 1000), (4096, 12_345)] {
            assert_eq!(mul_mod(xnmodp(a), xnmodp(b)), xnmodp(a.wrapping_add(b)), "x^{a} * x^{b}");
        }
        for value in [0_u32, 1, ONE, 0xDEAD_BEEF] {
            assert_eq!(mul_mod(ONE, value), value);
            assert_eq!(mul_mod(value, ONE), value);
        }
    }

    #[test]
    fn advancing_a_register_over_zero_bytes_is_a_multiplication() {
        let zeros = [0_u8; 300];
        for state in [1_u32, 0xFFFF_FFFF, 0x1234_5678] {
            for len in [0_usize, 1, 7, 16, 64, 300] {
                let bytes = zeros.get(..len).unwrap_or_default();
                assert_eq!(
                    software::update_raw(state, bytes),
                    mul_mod(state, xnmodp(u64::try_from(len).unwrap_or(0).wrapping_mul(8))),
                    "{len} zero bytes"
                );
            }
        }
    }

    #[test]
    fn fold_constants_are_the_published_ones() {
        // The CRC-32C folding constants of the Intel carry-less multiplication paper:
        // folding by 128 bits and by 512 bits.
        assert_eq!(fold_constants(16), (0xF20C_0DFE, 0x493C_7D27));
        assert_eq!(fold_constants(64), (0x740E_EF02, 0x9E4A_DDF8));
        assert_eq!(fold_constants(32), (0x3DA6_D0CB, 0xBA4F_C28E));
        assert_eq!(fold_constants(128), (0x6992_CEA2, 0x0D3B_6092));
    }

    #[test]
    fn combine_matches_append_across_prefix_crcs_and_lengths() {
        let buf: alloc::vec::Vec<u8> = (0_usize..65_537)
            .map(|i| u8::try_from((i.wrapping_mul(31).wrapping_add(7)) & 0xFF).unwrap_or(0))
            .collect();
        for crc1 in [0_u32, 1, 0x1234_5678, 0xDEAD_BEEF, u32::MAX] {
            for len in [0_usize, 1, 2, 7, 15, 16, 52, 64, 128, 1024, 4096, 65_537] {
                let slice = buf.get(..len).unwrap_or_default();
                let direct = super::crc32c_append(crc1, slice);
                let combined = super::crc32c_combine(crc1, super::crc32c(slice), len);
                assert_eq!(combined, direct, "crc1={crc1:#x} len={len}");
            }
        }
    }
}

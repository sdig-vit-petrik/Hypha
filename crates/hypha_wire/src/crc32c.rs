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
/// $x^{8N} \bmod P(x)$. Only the hardware kernels use it: Miri and other targets
/// run the software table.
#[cfg(all(any(target_arch = "aarch64", target_arch = "x86_64"), not(miri)))]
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
    #[must_use]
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
        reason = "compile-time generation of fixed 32-entry shift table"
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

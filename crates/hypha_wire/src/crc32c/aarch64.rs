//! Hardware-accelerated CRC-32C kernels for `aarch64`.
//!
//! Uses `CRC32` instructions for small messages and tails, and fuses 8-way 128-bit
//! `PMULL` carry-less folding (128 B/iter) with 4-way `CRC32` (64 B/iter) for large
//! payloads so both the NEON/PMULL pipes and the CRC unit run in parallel. When the
//! `sha3` extension is present, `veor3q_u64` fuses each three-input XOR into one
//! instruction.

use core::arch::aarch64::{
    __crc32cb, __crc32cd, __crc32ch, __crc32cw, uint64x2_t, veor3q_u64, veorq_u64, vgetq_lane_u64,
    vld1q_u8, vld1q_u64, vmull_high_p64, vmull_p64, vreinterpretq_p64_u64, vreinterpretq_u64_p128,
    vreinterpretq_u64_u8, vsetq_lane_u64,
};
use core::sync::atomic::{AtomicU8, Ordering};

use super::constants::{
    CRC_LANE_STRIDE, FOLD_16, FOLD_32, FOLD_64, FOLD_128, FUSED_STEP, PMULL_STRIDE, SHIFT_POW2,
};
use super::gf2::{mul_mod, xnmodp};
use super::software;

const BACKEND_UNKNOWN: u8 = 0;
const BACKEND_SOFTWARE: u8 = 1;
const BACKEND_CRC: u8 = 2;
const BACKEND_FUSED: u8 = 3;
const BACKEND_FUSED_EOR3: u8 = 4;

static CACHED_BACKEND: AtomicU8 = AtomicU8::new(BACKEND_UNKNOWN);

fn detect_backend() -> u8 {
    let cached = CACHED_BACKEND.load(Ordering::Relaxed);
    if cached != BACKEND_UNKNOWN {
        return cached;
    }
    let detected = probe_backend();
    CACHED_BACKEND.store(detected, Ordering::Relaxed);
    detected
}

/// The fastest kernel for a CPU with these features. `pmull` is the carry-less multiply,
/// which the compile-time feature names call `aes`.
const fn backend_for(crc: bool, pmull: bool, sha3: bool) -> u8 {
    if crc && pmull && sha3 {
        BACKEND_FUSED_EOR3
    } else if crc && pmull {
        BACKEND_FUSED
    } else if crc {
        BACKEND_CRC
    } else {
        BACKEND_SOFTWARE
    }
}

fn probe_backend() -> u8 {
    backend_for(
        std::arch::is_aarch64_feature_detected!("crc"),
        std::arch::is_aarch64_feature_detected!("pmull"),
        std::arch::is_aarch64_feature_detected!("sha3"),
    )
}

/// Dispatch to the fastest supported CRC-32C kernel on this CPU.
#[must_use]
pub(super) fn update_raw(state: u32, bytes: &[u8]) -> u32 {
    match detect_backend() {
        BACKEND_FUSED_EOR3 => {
            // SAFETY: `detect_backend` verified `crc`, `pmull` (`aes`) and `sha3`.
            #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C SIMD")]
            unsafe {
                update_fused_eor3(state, bytes)
            }
        }
        // COVERAGE: the test host has SHA3 and probes as FUSED_EOR3, so the three arms below
        // run only on a CPU without SHA3, PMULL or CRC; the `try_` functions test their kernels.
        BACKEND_FUSED => {
            // SAFETY: `detect_backend` verified `crc` and `pmull` (`aes`).
            #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C SIMD")]
            unsafe {
                update_fused(state, bytes)
            }
        }
        BACKEND_CRC => {
            // SAFETY: `detect_backend` verified `crc`.
            #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C hardware")]
            unsafe {
                update_crc_only(state, bytes)
            }
        }
        _ => software::update_raw(state, bytes),
    }
}

/// Explicit CRC-only path for backend equivalence tests.
#[must_use]
pub(super) fn try_crc_only(state: u32, bytes: &[u8]) -> Option<u32> {
    if detect_backend() >= BACKEND_CRC {
        // SAFETY: `detect_backend() >= BACKEND_CRC` guarantees `crc` is supported.
        #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C test")]
        Some(unsafe { update_crc_only(state, bytes) })
    } else {
        // COVERAGE: the test host has CRC, so this arm is reached only on a CPU without it;
        // the caller then gets None.
        None
    }
}

/// Explicit fused PMULL (without EOR3) path for backend equivalence tests.
#[must_use]
pub(super) fn try_fused(state: u32, bytes: &[u8]) -> Option<u32> {
    if detect_backend() >= BACKEND_FUSED {
        // SAFETY: `detect_backend() >= BACKEND_FUSED` guarantees `crc` and `pmull`.
        #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C test")]
        Some(unsafe { update_fused(state, bytes) })
    } else {
        // COVERAGE: the test host has CRC and PMULL, so this arm is reached only on a CPU
        // without them; the caller then gets None.
        None
    }
}

/// Explicit fused PMULL + EOR3 path for backend equivalence tests.
#[must_use]
pub(super) fn try_fused_eor3(state: u32, bytes: &[u8]) -> Option<u32> {
    if detect_backend() >= BACKEND_FUSED_EOR3 {
        // SAFETY: `detect_backend() >= BACKEND_FUSED_EOR3` guarantees `crc`, `pmull`, `sha3`.
        #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C test")]
        Some(unsafe { update_fused_eor3(state, bytes) })
    } else {
        // COVERAGE: the test host has CRC, PMULL and SHA3, so this arm is reached only on a
        // CPU without them; the caller then gets None.
        None
    }
}

const CRC_ONLY_BLOCK: usize = 3 * 256;
const K_256: u32 = xnmodp(256 * 8);

/// Scalar + 3-way unrolled hardware CRC-32C using only the `crc` extension.
///
/// # Safety
/// The CPU must support `crc`, the feature in this function's
/// `#[target_feature]`. `update_raw` and `try_crc_only` call it only after
/// `detect_backend` verifies `crc`. It takes a slice and reads only inside
/// `bytes`.
#[expect(unsafe_code, reason = "aarch64 CRC-32C hardware intrinsics")]
#[target_feature(enable = "crc")]
unsafe fn update_crc_only(mut state: u32, bytes: &[u8]) -> u32 {
    let mut rest = bytes;
    // 3-way parallel CRC32 for medium/large inputs when PMULL is absent.
    while rest.len() >= CRC_ONLY_BLOCK {
        let (head, tail) = rest.split_at(CRC_ONLY_BLOCK);
        let (s0, s12) = head.split_at(256);
        let (s1, s2) = s12.split_at(256);
        let (c0_chunks, _) = s0.as_chunks::<8>();
        let (c1_chunks, _) = s1.as_chunks::<8>();
        let (c2_chunks, _) = s2.as_chunks::<8>();
        let mut c0 = state;
        let mut c1 = 0_u32;
        let mut c2 = 0_u32;
        for ((w0, w1), w2) in c0_chunks.iter().zip(c1_chunks.iter()).zip(c2_chunks.iter()) {
            c0 = __crc32cd(c0, u64::from_le_bytes(*w0));
            c1 = __crc32cd(c1, u64::from_le_bytes(*w1));
            c2 = __crc32cd(c2, u64::from_le_bytes(*w2));
        }
        state = mul_mod(mul_mod(c0, K_256) ^ c1, K_256) ^ c2;
        rest = tail;
    }
    // SAFETY: Caller has `crc` enabled.
    unsafe { update_crc_scalar(state, rest) }
}

/// Scalar hardware CRC-32C: 8-, 4-, 2-, and 1-byte steps.
///
/// # Safety
/// The CPU must support `crc`, the feature in this function's
/// `#[target_feature]`. Its callers are the `crc` functions of this file,
/// reached only after `detect_backend` verifies `crc`. It takes a slice and
/// reads only inside `bytes`.
#[expect(unsafe_code, reason = "aarch64 CRC-32C scalar hardware intrinsics")]
#[target_feature(enable = "crc")]
unsafe fn update_crc_scalar(mut state: u32, bytes: &[u8]) -> u32 {
    let (chunks, mut rest) = bytes.as_chunks::<8>();
    for chunk in chunks {
        state = __crc32cd(state, u64::from_le_bytes(*chunk));
    }
    if let Some((word, tail)) = rest.split_first_chunk::<4>() {
        state = __crc32cw(state, u32::from_le_bytes(*word));
        rest = tail;
    }
    if let Some((half, tail)) = rest.split_first_chunk::<2>() {
        state = __crc32ch(state, u16::from_le_bytes(*half));
        rest = tail;
    }
    if let Some((&byte, _)) = rest.split_first() {
        state = __crc32cb(state, byte);
    }
    state
}

/// Unaligned 16-byte load from `ptr` as two `u64` lanes.
///
/// # Safety
/// `ptr` must be valid for a 16-byte read. It need not be aligned.
/// The CPU must support `neon`, the feature in this function's
/// `#[target_feature]`. `AArch64` always has it.
/// The fused kernels call it only at offsets below their `consumed` count. Its
/// length check keeps every such read inside `bytes`.
#[expect(unsafe_code, reason = "aarch64 NEON unaligned 16-byte load")]
#[target_feature(enable = "neon")]
#[inline]
unsafe fn load_u64x2(ptr: *const u8) -> uint64x2_t {
    // SAFETY: Caller guarantees `ptr` is valid for a 16-byte read.
    unsafe { vreinterpretq_u64_u8(vld1q_u8(ptr)) }
}

/// Pack a `(k_lo, k_hi)` constant pair into one NEON register so folding uses
/// `pmull` + `pmull2` with zero GP-to-SIMD register transfers.
///
/// # Safety
/// The CPU must support `neon`, the feature in this function's
/// `#[target_feature]`. `AArch64` always has it.
/// It takes no pointer argument. The pair it loads is a local array.
#[expect(unsafe_code, reason = "aarch64 NEON constant register load")]
#[target_feature(enable = "neon")]
#[inline]
unsafe fn fold_vec(k: (u64, u64)) -> uint64x2_t {
    let pair = [k.0, k.1];
    // SAFETY: `pair` holds two contiguous `u64` lanes (16 bytes).
    unsafe { vld1q_u64(pair.as_ptr()) }
}

/// Fold 16-byte lane `v` forward onto `next` using `pmull` + `pmull2` + `veorq_u64`.
///
/// # Safety
/// The CPU must support `neon` and `aes`, the features in this function's
/// `#[target_feature]`. `aes` is the PMULL instruction set, which
/// `detect_backend` probes as `pmull`. The fused kernels call it only after
/// `detect_backend` verifies `crc` and `pmull`. It takes no pointer.
#[expect(unsafe_code, reason = "aarch64 PMULL carry-less folding intrinsics")]
#[target_feature(enable = "neon,aes")]
#[inline]
unsafe fn fold_neon(v: uint64x2_t, next: uint64x2_t, k: uint64x2_t) -> uint64x2_t {
    let lo = vreinterpretq_u64_p128(vmull_p64(vgetq_lane_u64::<0>(v), vgetq_lane_u64::<0>(k)));
    let hi =
        vreinterpretq_u64_p128(vmull_high_p64(vreinterpretq_p64_u64(v), vreinterpretq_p64_u64(k)));
    veorq_u64(veorq_u64(lo, hi), next)
}

/// Fold 16-byte lane `v` forward onto `next` using `pmull` + `pmull2` + `veor3q_u64`.
///
/// # Safety
/// The CPU must support `neon`, `aes` and `sha3`, the features in this
/// function's `#[target_feature]`. `aes` is probed as `pmull`.
/// `update_fused_eor3` calls it only after `detect_backend` verifies `crc`,
/// `pmull` and `sha3`. It takes no pointer.
#[expect(unsafe_code, reason = "aarch64 PMULL + EOR3 carry-less folding intrinsics")]
#[target_feature(enable = "neon,aes,sha3")]
#[inline]
unsafe fn fold_eor3(v: uint64x2_t, next: uint64x2_t, k: uint64x2_t) -> uint64x2_t {
    let lo = vreinterpretq_u64_p128(vmull_p64(vgetq_lane_u64::<0>(v), vgetq_lane_u64::<0>(k)));
    let hi =
        vreinterpretq_u64_p128(vmull_high_p64(vreinterpretq_p64_u64(v), vreinterpretq_p64_u64(k)));
    veor3q_u64(lo, hi, next)
}

/// XOR 32-bit CRC register `state` into the low 32 bits of `v`.
///
/// # Safety
/// The CPU must support `neon`, the feature in this function's
/// `#[target_feature]`. `AArch64` always has it. It takes no pointer.
#[expect(unsafe_code, reason = "aarch64 NEON lane manipulation")]
#[target_feature(enable = "neon")]
#[inline]
unsafe fn xor_state(v: uint64x2_t, state: u32) -> uint64x2_t {
    let lo = vgetq_lane_u64::<0>(v) ^ u64::from(state);
    vsetq_lane_u64::<0>(lo, v)
}

/// Reduce one 16-byte folded vector to a 32-bit raw CRC register via two `__crc32cd`.
///
/// # Safety
/// The CPU must support `crc` and `neon`, the features in this function's
/// `#[target_feature]`. `neon` is always present on `AArch64`. The fused kernels
/// reach it only after `detect_backend` verifies `crc` and `pmull`. It takes no
/// pointer.
#[expect(unsafe_code, reason = "aarch64 CRC-32C vector reduction")]
#[target_feature(enable = "crc,neon")]
#[inline]
unsafe fn reduce_16(v: uint64x2_t) -> u32 {
    let crc = __crc32cd(0, vgetq_lane_u64::<0>(v));
    __crc32cd(crc, vgetq_lane_u64::<1>(v))
}

/// Advance raw CRC register `crc` by $N$ zero bytes using pre-offset constant
/// `k_minus_33 = x^(8N - 33) mod P(x)` in two hardware instructions (`pmull` + `crc32cx`).
///
/// # Safety
/// The CPU must support `crc` and `aes`, the features in this function's
/// `#[target_feature]`. `aes` is probed as `pmull`. Its callers are
/// `lane_shift_const` and the fused kernels, reached only after `detect_backend`
/// verifies `crc` and `pmull`. It takes no pointer.
#[expect(unsafe_code, reason = "aarch64 hardware GF(2) CRC shift")]
#[target_feature(enable = "crc,aes")]
#[inline]
unsafe fn shift_hw(crc: u32, k_minus_33: u32) -> u32 {
    let prod = vmull_p64(u64::from(crc), u64::from(k_minus_33));
    let [b0, b1, b2, b3, b4, b5, b6, b7, ..] = prod.to_le_bytes();
    __crc32cd(0, u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]))
}

/// Compute `x^(8 * CRC_LANE_STRIDE * iters - 33) mod P(x)` for `iters >= 1` using
/// hardware carry-less multiplication over [`SHIFT_POW2`].
///
/// # Safety
/// The CPU must support `crc` and `aes`, the features in this function's
/// `#[target_feature]`. `aes` is probed as `pmull`. The fused kernels call it
/// only after `detect_backend` verifies `crc` and `pmull`. It takes no pointer.
#[expect(unsafe_code, reason = "aarch64 hardware GF(2) exponentiation over SHIFT_POW2")]
#[target_feature(enable = "crc,aes")]
#[inline]
unsafe fn lane_shift_const(iters: usize) -> u32 {
    #[expect(
        clippy::as_conversions,
        reason = "trailing_zeros() on usize is at most 64 and fits in usize"
    )]
    let first = iters.trailing_zeros() as usize;
    let mut k = SHIFT_POW2.get(first).copied().unwrap_or(0);
    let mut remaining = iters & iters.wrapping_sub(1);
    while remaining != 0 {
        #[expect(
            clippy::as_conversions,
            reason = "trailing_zeros() on usize is at most 64 and fits in usize"
        )]
        let bit = remaining.trailing_zeros() as usize;
        if let Some(&pow) = SHIFT_POW2.get(bit) {
            // SAFETY: `crc` and `aes` are enabled by this function's `target_feature`.
            k = unsafe { shift_hw(k, pow) };
        }
        remaining &= remaining.wrapping_sub(1);
    }
    k
}

/// Load a little-endian `u64` from `ptr`.
///
/// # Safety
/// `ptr` must be valid for an 8-byte read.
#[expect(unsafe_code, reason = "unaligned 8-byte read inside bounds-checked CRC loop")]
#[inline]
unsafe fn read_u64_le(ptr: *const u8) -> u64 {
    // SAFETY: Caller guarantees `ptr` is valid for an 8-byte read.
    u64::from_le(unsafe { ptr.cast::<u64>().read_unaligned() })
}

/// Generate a fused 8-way PMULL + 3-way CRC32 kernel with `#[target_feature]` directly
/// on the loop function so LLVM inlines every intrinsic with zero call overhead.
macro_rules! define_fused_kernel {
    ($name:ident, $features:literal, $fold_fn:ident) => {
        /// Fused kernel: 8-way PMULL folding and 4-way CRC32 over `bytes`.
        ///
        /// # Safety
        /// The CPU must support the features in this function's `#[target_feature]`:
        /// `crc`, `aes` and `neon`, and `sha3` for `update_fused_eor3`. `aes` is
        /// probed as `pmull`. `update_raw`, `try_fused` and `try_fused_eor3` call these
        /// only after `detect_backend` verifies those features. It takes no raw pointer.
        /// Its raw reads stay inside `bytes`, under the `consumed <= rest.len()` checks.
        #[expect(unsafe_code, reason = "aarch64 fused PMULL + CRC32 kernel")]
        #[target_feature(enable = $features)]
        unsafe fn $name(mut state: u32, bytes: &[u8]) -> u32 {
            // Short inputs: skip SIMD setup for lowest small-message latency.
            if bytes.len() < 256 {
                // SAFETY: `crc` is enabled by this function's `target_feature`.
                return unsafe { update_crc_scalar(state, bytes) };
            }

            let mut rest = bytes;
            // SAFETY: `neon` is enabled by this function's `target_feature`.
            let (k128, k64, k32, k16) = unsafe {
                (fold_vec(FOLD_128), fold_vec(FOLD_64), fold_vec(FOLD_32), fold_vec(FOLD_16))
            };

            // Large inputs (>= 1024 B): fuse 8-way PMULL (128 B/iter) on the first region
            // with 4-way CRC32 (4 x 16 B = 64 B/iter) on the next four contiguous regions.
            if rest.len() >= 1024 {
                let iters = rest.len().wrapping_sub(PMULL_STRIDE) / FUSED_STEP;
                let pmull_bytes = iters.wrapping_add(1).wrapping_mul(PMULL_STRIDE);
                let lane_bytes = iters.wrapping_mul(CRC_LANE_STRIDE);
                let consumed = pmull_bytes.wrapping_add(lane_bytes.wrapping_mul(4));
                // COVERAGE: from 1024 bytes `iters` is at least 4 and `consumed` is at most
                // `rest.len()`, so this guard of the pointer loop never fails; only its closing
                // line shows as unrun.
                if iters > 0 && consumed <= rest.len() {
                    let base = rest.as_ptr();
                    // SAFETY: `consumed <= rest.len()` guarantees every offset in `0..consumed` is in bounds.
                    unsafe {
                        let mut p_ptr = base;
                        let mut x0 = xor_state(load_u64x2(p_ptr), state);
                        let mut x1 = load_u64x2(p_ptr.add(16));
                        let mut x2 = load_u64x2(p_ptr.add(32));
                        let mut x3 = load_u64x2(p_ptr.add(48));
                        let mut x4 = load_u64x2(p_ptr.add(64));
                        let mut x5 = load_u64x2(p_ptr.add(80));
                        let mut x6 = load_u64x2(p_ptr.add(96));
                        let mut x7 = load_u64x2(p_ptr.add(112));
                        p_ptr = p_ptr.add(PMULL_STRIDE);

                        let mut c0_ptr = base.add(pmull_bytes);
                        let mut c1_ptr = c0_ptr.add(lane_bytes);
                        let mut c2_ptr = c1_ptr.add(lane_bytes);
                        let mut c3_ptr = c2_ptr.add(lane_bytes);
                        let mut c0 = 0_u32;
                        let mut c1 = 0_u32;
                        let mut c2 = 0_u32;
                        let mut c3 = 0_u32;

                        for _ in 0..iters {
                            x0 = $fold_fn(x0, load_u64x2(p_ptr), k128);
                            c0 = __crc32cd(c0, read_u64_le(c0_ptr));
                            x1 = $fold_fn(x1, load_u64x2(p_ptr.add(16)), k128);
                            c1 = __crc32cd(c1, read_u64_le(c1_ptr));
                            x2 = $fold_fn(x2, load_u64x2(p_ptr.add(32)), k128);
                            c2 = __crc32cd(c2, read_u64_le(c2_ptr));
                            x3 = $fold_fn(x3, load_u64x2(p_ptr.add(48)), k128);
                            c3 = __crc32cd(c3, read_u64_le(c3_ptr));
                            x4 = $fold_fn(x4, load_u64x2(p_ptr.add(64)), k128);
                            c0 = __crc32cd(c0, read_u64_le(c0_ptr.add(8)));
                            x5 = $fold_fn(x5, load_u64x2(p_ptr.add(80)), k128);
                            c1 = __crc32cd(c1, read_u64_le(c1_ptr.add(8)));
                            x6 = $fold_fn(x6, load_u64x2(p_ptr.add(96)), k128);
                            c2 = __crc32cd(c2, read_u64_le(c2_ptr.add(8)));
                            x7 = $fold_fn(x7, load_u64x2(p_ptr.add(112)), k128);
                            c3 = __crc32cd(c3, read_u64_le(c3_ptr.add(8)));

                            p_ptr = p_ptr.add(PMULL_STRIDE);
                            c0_ptr = c0_ptr.add(CRC_LANE_STRIDE);
                            c1_ptr = c1_ptr.add(CRC_LANE_STRIDE);
                            c2_ptr = c2_ptr.add(CRC_LANE_STRIDE);
                            c3_ptr = c3_ptr.add(CRC_LANE_STRIDE);
                        }

                        // Reduce 8 lanes -> 4 -> 2 -> 1 -> u32.
                        let y0 = $fold_fn(x0, x4, k64);
                        let y1 = $fold_fn(x1, x5, k64);
                        let y2 = $fold_fn(x2, x6, k64);
                        let y3 = $fold_fn(x3, x7, k64);
                        let z0 = $fold_fn(y0, y2, k32);
                        let z1 = $fold_fn(y1, y3, k32);
                        let crc_p = reduce_16($fold_fn(z0, z1, k16));

                        // Combine the PMULL region and the four equal-length CRC regions in O(popcount(iters)).
                        let k = lane_shift_const(iters);
                        let combined = shift_hw(crc_p, k) ^ c0;
                        let combined = shift_hw(combined, k) ^ c1;
                        let combined = shift_hw(combined, k) ^ c2;
                        state = shift_hw(combined, k) ^ c3;
                    }
                    rest = rest.get(consumed..).unwrap_or(&[]);
                }
            }

            // Medium inputs (or tail >= 128 B): 4-way PMULL (64 B/iter).
            if rest.len() >= 128 {
                let blocks = rest.len() / 64;
                let consumed = blocks.wrapping_mul(64);
                let base = rest.as_ptr();
                // SAFETY: `consumed <= rest.len()` and `blocks >= 2` guarantees every offset is in bounds.
                unsafe {
                    let mut ptr = base;
                    let mut x0 = xor_state(load_u64x2(ptr), state);
                    let mut x1 = load_u64x2(ptr.add(16));
                    let mut x2 = load_u64x2(ptr.add(32));
                    let mut x3 = load_u64x2(ptr.add(48));
                    ptr = ptr.add(64);
                    for _ in 1..blocks {
                        x0 = $fold_fn(x0, load_u64x2(ptr), k64);
                        x1 = $fold_fn(x1, load_u64x2(ptr.add(16)), k64);
                        x2 = $fold_fn(x2, load_u64x2(ptr.add(32)), k64);
                        x3 = $fold_fn(x3, load_u64x2(ptr.add(48)), k64);
                        ptr = ptr.add(64);
                    }
                    let z0 = $fold_fn(x0, x2, k32);
                    let z1 = $fold_fn(x1, x3, k32);
                    state = reduce_16($fold_fn(z0, z1, k16));
                }
                rest = rest.get(consumed..).unwrap_or(&[]);
            }

            // Remaining tail (< 128 B): scalar CRC32 instructions.
            // SAFETY: `crc` is enabled by this function's `target_feature`.
            unsafe { update_crc_scalar(state, rest) }
        }
    };
}

define_fused_kernel!(update_fused, "crc,aes,neon", fold_neon);
define_fused_kernel!(update_fused_eor3, "crc,aes,sha3,neon", fold_eor3);

#[cfg(test)]
mod tests {
    use super::{BACKEND_CRC, BACKEND_FUSED, BACKEND_FUSED_EOR3, BACKEND_SOFTWARE, backend_for};

    #[test]
    fn the_fastest_kernel_the_cpu_features_allow_is_chosen() {
        // (crc, pmull, sha3, kernel): SHA3 adds nothing without the fused kernel's features.
        let rows = [
            (true, true, true, BACKEND_FUSED_EOR3),
            (true, true, false, BACKEND_FUSED),
            (true, false, true, BACKEND_CRC),
            (true, false, false, BACKEND_CRC),
            (false, true, true, BACKEND_SOFTWARE),
            (false, true, false, BACKEND_SOFTWARE),
            (false, false, true, BACKEND_SOFTWARE),
            (false, false, false, BACKEND_SOFTWARE),
        ];
        for (crc, pmull, sha3, kernel) in rows {
            assert_eq!(
                backend_for(crc, pmull, sha3),
                kernel,
                "crc {crc} pmull {pmull} sha3 {sha3}"
            );
        }
    }
}

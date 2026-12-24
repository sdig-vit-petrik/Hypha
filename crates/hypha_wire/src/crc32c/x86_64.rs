//! Hardware-accelerated CRC-32C kernels for `x86_64`.
//!
//! Uses `SSE4.2` CRC-32C instructions for small messages and tails, and fuses 8-way
//! 128-bit `PCLMULQDQ` carry-less folding (128 B/iter) with 4-way `SSE4.2` CRC-32C
//! (64 B/iter) for large payloads.

use core::arch::x86_64::{
    __m128i, _mm_clmulepi64_si128, _mm_crc32_u8, _mm_crc32_u16, _mm_crc32_u32, _mm_crc32_u64,
    _mm_cvtsi32_si128, _mm_cvtsi128_si64, _mm_extract_epi64, _mm_loadu_si128, _mm_set_epi64x,
    _mm_xor_si128,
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

/// The fastest kernel for a CPU with these features.
const fn backend_for(sse42: bool, pclmul: bool) -> u8 {
    if sse42 && pclmul {
        BACKEND_FUSED
    } else if sse42 {
        BACKEND_CRC
    } else {
        BACKEND_SOFTWARE
    }
}

fn probe_backend() -> u8 {
    backend_for(std::is_x86_feature_detected!("sse4.2"), std::is_x86_feature_detected!("pclmulqdq"))
}

/// Dispatch to the fastest supported CRC-32C kernel on this CPU.
#[must_use]
pub(super) fn update_raw(state: u32, bytes: &[u8]) -> u32 {
    match detect_backend() {
        BACKEND_FUSED => {
            // SAFETY: `detect_backend` verified `sse4.2` and `pclmulqdq`.
            #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C SIMD")]
            unsafe {
                update_fused(state, bytes)
            }
        }
        // COVERAGE: the test host has PCLMULQDQ and probes as FUSED, so the two arms below run
        // only on a CPU without it or SSE4.2; `try_crc_only` and the software tests cover their
        // kernels.
        BACKEND_CRC => {
            // SAFETY: `detect_backend` verified `sse4.2`.
            #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C hardware")]
            unsafe {
                update_crc_only(state, bytes)
            }
        }
        _ => software::update_raw(state, bytes),
    }
}

/// Explicit SSE4.2-only path for backend equivalence tests.
#[must_use]
pub(super) fn try_crc_only(state: u32, bytes: &[u8]) -> Option<u32> {
    if detect_backend() >= BACKEND_CRC {
        // SAFETY: `detect_backend() >= BACKEND_CRC` guarantees `sse4.2`.
        #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C test")]
        Some(unsafe { update_crc_only(state, bytes) })
    } else {
        // COVERAGE: the test host has SSE4.2, so this arm is reached only on a CPU without it;
        // the caller then gets None.
        None
    }
}

/// Explicit fused SSE4.2 + PCLMULQDQ path for backend equivalence tests.
#[must_use]
pub(super) fn try_fused(state: u32, bytes: &[u8]) -> Option<u32> {
    if detect_backend() >= BACKEND_FUSED {
        // SAFETY: `detect_backend() >= BACKEND_FUSED` guarantees `sse4.2` and `pclmulqdq`.
        #[expect(unsafe_code, reason = "verified CPU feature dispatch for CRC-32C test")]
        Some(unsafe { update_fused(state, bytes) })
    } else {
        // COVERAGE: the test host has SSE4.2 and PCLMULQDQ, so this arm is reached only on a
        // CPU without them; the caller then gets None.
        None
    }
}

/// One CRC-32C step: fold a 64-bit word into `state`.
///
/// # Safety
/// The CPU must support `sse4.2`, the feature in this function's
/// `#[target_feature]`.
/// `detect_backend` verifies `sse4.2` before any caller runs. The callers are
/// the `sse4.2` functions of this file.
#[expect(unsafe_code, reason = "x86_64 SSE4.2 64-bit CRC-32C intrinsic")]
#[target_feature(enable = "sse4.2")]
#[inline]
unsafe fn crc64(state: u32, word: u64) -> u32 {
    // `_mm_crc32_u64` leaves the upper 32 bits zero.
    u32::try_from(_mm_crc32_u64(u64::from(state), word)).unwrap_or(0)
}

const CRC_ONLY_BLOCK: usize = 3 * 256;
const K_256: u32 = xnmodp(256 * 8);

/// Scalar + 3-way unrolled hardware CRC-32C using only `sse4.2`.
///
/// # Safety
/// The CPU must support `sse4.2`, the feature in this function's
/// `#[target_feature]`.
/// `update_raw` and `try_crc_only` call it only after `detect_backend`
/// verifies `sse4.2`. It takes a slice and reads only inside `bytes`.
#[expect(unsafe_code, reason = "x86_64 SSE4.2 CRC-32C hardware intrinsics")]
#[target_feature(enable = "sse4.2")]
unsafe fn update_crc_only(mut state: u32, bytes: &[u8]) -> u32 {
    let mut rest = bytes;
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
            // SAFETY: Caller has `sse4.2` enabled.
            unsafe {
                c0 = crc64(c0, u64::from_le_bytes(*w0));
                c1 = crc64(c1, u64::from_le_bytes(*w1));
                c2 = crc64(c2, u64::from_le_bytes(*w2));
            }
        }
        state = mul_mod(mul_mod(c0, K_256) ^ c1, K_256) ^ c2;
        rest = tail;
    }
    // SAFETY: Caller has `sse4.2` enabled.
    unsafe { update_crc_scalar(state, rest) }
}

/// Scalar hardware CRC-32C: 8-, 4-, 2-, and 1-byte steps.
///
/// # Safety
/// The CPU must support `sse4.2`, the feature in this function's
/// `#[target_feature]`.
/// Its callers are the `sse4.2` functions of this file, reached only after
/// `detect_backend` verifies `sse4.2`. It takes a slice and reads only inside
/// `bytes`.
#[expect(unsafe_code, reason = "x86_64 SSE4.2 scalar CRC-32C hardware intrinsics")]
#[target_feature(enable = "sse4.2")]
unsafe fn update_crc_scalar(mut state: u32, bytes: &[u8]) -> u32 {
    let (chunks, mut rest) = bytes.as_chunks::<8>();
    for chunk in chunks {
        // SAFETY: Caller has `sse4.2` enabled.
        state = unsafe { crc64(state, u64::from_le_bytes(*chunk)) };
    }
    if let Some((word, tail)) = rest.split_first_chunk::<4>() {
        state = _mm_crc32_u32(state, u32::from_le_bytes(*word));
        rest = tail;
    }
    if let Some((half, tail)) = rest.split_first_chunk::<2>() {
        state = _mm_crc32_u16(state, u16::from_le_bytes(*half));
        rest = tail;
    }
    if let Some((&byte, _)) = rest.split_first() {
        state = _mm_crc32_u8(state, byte);
    }
    state
}

/// Unaligned 16-byte load from `ptr`.
///
/// # Safety
/// `ptr` must be valid for a 16-byte read. It need not be aligned.
/// The CPU must support `sse2`, the feature in this function's
/// `#[target_feature]`. Every `x86_64` CPU has it.
/// `update_fused` calls it only at offsets below its `consumed` count. Its length
/// check keeps every such read inside `bytes`.
#[expect(unsafe_code, reason = "x86_64 unaligned 16-byte SIMD load")]
#[expect(clippy::cast_ptr_alignment, reason = "_mm_loadu_si128 performs an unaligned 16-byte load")]
#[target_feature(enable = "sse2")]
#[inline]
unsafe fn load_128(ptr: *const u8) -> __m128i {
    // SAFETY: Caller guarantees `ptr` is valid for a 16-byte read.
    unsafe { _mm_loadu_si128(ptr.cast::<__m128i>()) }
}

/// Pack a `(k_lo, k_hi)` constant pair into one `__m128i`.
///
/// # Safety
/// The CPU must support `sse2`, the feature in this function's
/// `#[target_feature]`. Every `x86_64` CPU has it.
/// It takes no pointer.
#[expect(unsafe_code, reason = "x86_64 SIMD constant register packing")]
#[target_feature(enable = "sse2")]
#[inline]
unsafe fn fold_vec(k: (u64, u64)) -> __m128i {
    _mm_set_epi64x(i64::from_ne_bytes(k.1.to_ne_bytes()), i64::from_ne_bytes(k.0.to_ne_bytes()))
}

/// One PCLMULQDQ fold step: carry-less multiply `v` by `k`, XOR in `next`.
///
/// # Safety
/// The CPU must support `sse2` and `pclmulqdq`, the features in this
/// function's `#[target_feature]`. `update_fused` calls it only after
/// `detect_backend` verifies `pclmulqdq`. It takes no pointer.
#[expect(unsafe_code, reason = "x86_64 PCLMULQDQ carry-less folding intrinsics")]
#[target_feature(enable = "sse2,pclmulqdq")]
#[inline]
unsafe fn fold_pclmul(v: __m128i, next: __m128i, k: __m128i) -> __m128i {
    let lo = _mm_clmulepi64_si128::<0x00>(v, k);
    let hi = _mm_clmulepi64_si128::<0x11>(v, k);
    _mm_xor_si128(_mm_xor_si128(lo, hi), next)
}

/// Reduce a 16-byte vector to a raw CRC-32C register.
///
/// # Safety
/// The CPU must support `sse4.2`, the feature in this function's
/// `#[target_feature]`.
/// Its callers are the `sse4.2` functions of this file, reached only after
/// `detect_backend` verifies `sse4.2`. It takes no pointer.
#[expect(unsafe_code, reason = "x86_64 SSE4.2 16-byte vector reduction")]
#[target_feature(enable = "sse4.2")]
#[inline]
unsafe fn reduce_16(v: __m128i) -> u32 {
    let lo = u64::from_ne_bytes(_mm_cvtsi128_si64(v).to_ne_bytes());
    let hi = u64::from_ne_bytes(_mm_extract_epi64::<1>(v).to_ne_bytes());
    // SAFETY: Caller has `sse4.2` enabled.
    unsafe {
        let crc = crc64(0, lo);
        crc64(crc, hi)
    }
}

/// Advance raw CRC register `crc` by $N$ zero bytes using pre-offset constant
/// `k_minus_33 = x^(8N - 33) mod P(x)` in two hardware instructions (`pclmulqdq` + `crc32`).
///
/// # Safety
/// The CPU must support `sse2`, `sse4.2` and `pclmulqdq`, the features in
/// this function's `#[target_feature]`. `lane_shift_const` and `update_fused`
/// call it only after `detect_backend` verifies `sse4.2` and `pclmulqdq`.
/// It takes no pointer.
#[expect(unsafe_code, reason = "x86_64 hardware GF(2) CRC shift")]
#[target_feature(enable = "sse2,sse4.2,pclmulqdq")]
#[inline]
unsafe fn shift_hw(crc: u32, k_minus_33: u32) -> u32 {
    let a = _mm_cvtsi32_si128(i32::from_ne_bytes(crc.to_ne_bytes()));
    let b = _mm_cvtsi32_si128(i32::from_ne_bytes(k_minus_33.to_ne_bytes()));
    let prod = _mm_clmulepi64_si128::<0x00>(a, b);
    let lo = u64::from_ne_bytes(_mm_cvtsi128_si64(prod).to_ne_bytes());
    // SAFETY: `sse4.2` is enabled by this function's `target_feature`.
    unsafe { crc64(0, lo) }
}

/// Compute `x^(8 * CRC_LANE_STRIDE * iters - 33) mod P(x)` for `iters >= 1` using
/// hardware carry-less multiplication over [`SHIFT_POW2`].
///
/// # Safety
/// The CPU must support `sse2`, `sse4.2` and `pclmulqdq`, the features in
/// this function's `#[target_feature]`. `update_fused` calls it only after
/// `detect_backend` verifies `sse4.2` and `pclmulqdq`. It takes no pointer.
#[expect(unsafe_code, reason = "x86_64 hardware GF(2) exponentiation over SHIFT_POW2")]
#[target_feature(enable = "sse2,sse4.2,pclmulqdq")]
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
            // SAFETY: `sse2`, `sse4.2`, `pclmulqdq` are enabled by this function's `target_feature`.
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

/// Fused 8-way PCLMULQDQ + 4-way SSE4.2 CRC-32C kernel.
///
/// # Safety
/// The CPU must support `sse2`, `sse4.2` and `pclmulqdq`, the features in
/// this function's `#[target_feature]`. `update_raw` calls it for the fused
/// backend and `try_fused` calls it, both only after `detect_backend` verifies
/// `sse4.2` and `pclmulqdq`. It takes no raw pointer. Its raw reads stay
/// inside `bytes`, because each read is below a `consumed` count that the
/// length checks keep within `bytes.len()`.
#[expect(unsafe_code, reason = "x86_64 SSE4.2 + PCLMULQDQ fused kernel")]
#[target_feature(enable = "sse2,sse4.2,pclmulqdq")]
unsafe fn update_fused(mut state: u32, bytes: &[u8]) -> u32 {
    if bytes.len() < 256 {
        // SAFETY: Caller has `sse4.2` enabled.
        return unsafe { update_crc_scalar(state, bytes) };
    }

    // SAFETY: Caller has `sse4.2` (`sse2`) enabled.
    let (k128, k64, k32, k16) =
        unsafe { (fold_vec(FOLD_128), fold_vec(FOLD_64), fold_vec(FOLD_32), fold_vec(FOLD_16)) };
    let mut rest = bytes;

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
                let state_vec = _mm_cvtsi32_si128(i32::from_ne_bytes(state.to_ne_bytes()));
                let mut p_ptr = base;
                let mut x0 = _mm_xor_si128(load_128(p_ptr), state_vec);
                let mut x1 = load_128(p_ptr.add(16));
                let mut x2 = load_128(p_ptr.add(32));
                let mut x3 = load_128(p_ptr.add(48));
                let mut x4 = load_128(p_ptr.add(64));
                let mut x5 = load_128(p_ptr.add(80));
                let mut x6 = load_128(p_ptr.add(96));
                let mut x7 = load_128(p_ptr.add(112));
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
                    x0 = fold_pclmul(x0, load_128(p_ptr), k128);
                    c0 = crc64(c0, read_u64_le(c0_ptr));
                    x1 = fold_pclmul(x1, load_128(p_ptr.add(16)), k128);
                    c1 = crc64(c1, read_u64_le(c1_ptr));
                    x2 = fold_pclmul(x2, load_128(p_ptr.add(32)), k128);
                    c2 = crc64(c2, read_u64_le(c2_ptr));
                    x3 = fold_pclmul(x3, load_128(p_ptr.add(48)), k128);
                    c3 = crc64(c3, read_u64_le(c3_ptr));
                    x4 = fold_pclmul(x4, load_128(p_ptr.add(64)), k128);
                    c0 = crc64(c0, read_u64_le(c0_ptr.add(8)));
                    x5 = fold_pclmul(x5, load_128(p_ptr.add(80)), k128);
                    c1 = crc64(c1, read_u64_le(c1_ptr.add(8)));
                    x6 = fold_pclmul(x6, load_128(p_ptr.add(96)), k128);
                    c2 = crc64(c2, read_u64_le(c2_ptr.add(8)));
                    x7 = fold_pclmul(x7, load_128(p_ptr.add(112)), k128);
                    c3 = crc64(c3, read_u64_le(c3_ptr.add(8)));

                    p_ptr = p_ptr.add(PMULL_STRIDE);
                    c0_ptr = c0_ptr.add(CRC_LANE_STRIDE);
                    c1_ptr = c1_ptr.add(CRC_LANE_STRIDE);
                    c2_ptr = c2_ptr.add(CRC_LANE_STRIDE);
                    c3_ptr = c3_ptr.add(CRC_LANE_STRIDE);
                }

                let y0 = fold_pclmul(x0, x4, k64);
                let y1 = fold_pclmul(x1, x5, k64);
                let y2 = fold_pclmul(x2, x6, k64);
                let y3 = fold_pclmul(x3, x7, k64);
                let z0 = fold_pclmul(y0, y2, k32);
                let z1 = fold_pclmul(y1, y3, k32);
                let crc_p = reduce_16(fold_pclmul(z0, z1, k16));

                let k = lane_shift_const(iters);
                let combined = shift_hw(crc_p, k) ^ c0;
                let combined = shift_hw(combined, k) ^ c1;
                let combined = shift_hw(combined, k) ^ c2;
                state = shift_hw(combined, k) ^ c3;
            }
            rest = rest.get(consumed..).unwrap_or(&[]);
        }
    }

    if rest.len() >= 128 {
        let blocks = rest.len() / 64;
        let consumed = blocks.wrapping_mul(64);
        let base = rest.as_ptr();
        // SAFETY: `consumed <= rest.len()` and `blocks >= 2` guarantees every offset is in bounds.
        unsafe {
            let state_vec = _mm_cvtsi32_si128(i32::from_ne_bytes(state.to_ne_bytes()));
            let mut ptr = base;
            let mut x0 = _mm_xor_si128(load_128(ptr), state_vec);
            let mut x1 = load_128(ptr.add(16));
            let mut x2 = load_128(ptr.add(32));
            let mut x3 = load_128(ptr.add(48));
            ptr = ptr.add(64);
            for _ in 1..blocks {
                x0 = fold_pclmul(x0, load_128(ptr), k64);
                x1 = fold_pclmul(x1, load_128(ptr.add(16)), k64);
                x2 = fold_pclmul(x2, load_128(ptr.add(32)), k64);
                x3 = fold_pclmul(x3, load_128(ptr.add(48)), k64);
                ptr = ptr.add(64);
            }
            let z0 = fold_pclmul(x0, x2, k32);
            let z1 = fold_pclmul(x1, x3, k32);
            state = reduce_16(fold_pclmul(z0, z1, k16));
        }
        rest = rest.get(consumed..).unwrap_or(&[]);
    }

    // SAFETY: Caller has `sse4.2` enabled.
    unsafe { update_crc_scalar(state, rest) }
}

#[cfg(test)]
mod tests {
    use super::{BACKEND_CRC, BACKEND_FUSED, BACKEND_SOFTWARE, backend_for};

    #[test]
    fn the_fastest_kernel_the_cpu_features_allow_is_chosen() {
        // (sse42, pclmul, kernel): PCLMULQDQ adds nothing without the CRC instructions.
        let rows = [
            (true, true, BACKEND_FUSED),
            (true, false, BACKEND_CRC),
            (false, true, BACKEND_SOFTWARE),
            (false, false, BACKEND_SOFTWARE),
        ];
        for (sse42, pclmul, kernel) in rows {
            assert_eq!(backend_for(sse42, pclmul), kernel, "sse4.2 {sse42} pclmulqdq {pclmul}");
        }
    }
}

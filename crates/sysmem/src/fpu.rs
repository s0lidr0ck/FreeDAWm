//! The CPU's floating-point control register, read and written (two instructions per platform:
//! the only `unsafe` in the crate besides `ffi`). See [`crate::FlushDenormals`].
//!
//! - x86_64: MXCSR bits 15 (FTZ, flush-to-zero: a subnormal result is 0) and 6 (DAZ,
//!   denormals-are-zero: a subnormal operand reads as 0). SSE2 is part of x86_64, so both are
//!   always there. `_mm_getcsr`/`_mm_setcsr` are deprecated in `std::arch`; `stmxcsr`/`ldmxcsr`
//!   are what they compiled to.
//! - aarch64: FPCR bit 24 (FZ: subnormal operands and results are 0, single and double precision).
//! - Elsewhere (wasm32 among them): nothing to set; the mode reads as unchanged.

/// The bits [`flush_bits`] sets.
#[cfg(target_arch = "x86_64")]
const BITS: u64 = (1 << 15) | (1 << 6);
#[cfg(target_arch = "aarch64")]
const BITS: u64 = 1 << 24;
#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
const BITS: u64 = 0;

/// The control register now (0 where there is none).
#[inline]
pub(crate) fn read() -> u64 {
    #[cfg(target_arch = "x86_64")]
    {
        let mut csr: u32 = 0;
        // SAFETY: `stmxcsr` stores the 4-byte MXCSR to the address given, which is `csr`, a live,
        // aligned, writable u32 on this stack frame. It changes no register and no flag.
        unsafe { std::arch::asm!("stmxcsr [{}]", in(reg) &raw mut csr, options(nostack, preserves_flags)) };
        u64::from(csr)
    }
    #[cfg(target_arch = "aarch64")]
    {
        let fpcr: u64;
        // SAFETY: reading FPCR is allowed at EL0 on every aarch64 OS and only copies it into a
        // general register; no memory, stack or flag is touched.
        unsafe { std::arch::asm!("mrs {}, fpcr", out(reg) fpcr, options(nomem, nostack, preserves_flags)) };
        fpcr
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        0
    }
}

/// Writes the control register (only ever a value [`read`] gave, with or without [`BITS`]).
#[inline]
pub(crate) fn write(v: u64) {
    #[cfg(target_arch = "x86_64")]
    {
        // MXCSR is 32 bits; `v` came from `read`, so the upper half is zero anyway.
        let csr = (v & 0xFFFF_FFFF) as u32;
        // SAFETY: `ldmxcsr` loads the 4-byte MXCSR from `csr`, a live aligned u32. Every value
        // written is one `stmxcsr` produced on this thread, with only FTZ and DAZ (bits the CPU
        // supports: DAZ is in every x86_64 CPU's MXCSR_MASK) possibly added, so it cannot raise
        // #GP for reserved bits. Exception masks and rounding mode are left as read. FTZ/DAZ only
        // change the results of arithmetic on or producing subnormal values (to 0); the guard
        // restores the previous value when it ends.
        unsafe { std::arch::asm!("ldmxcsr [{}]", in(reg) &raw const csr, options(nostack, preserves_flags, readonly)) };
    }
    #[cfg(target_arch = "aarch64")]
    {
        // SAFETY: writing FPCR is allowed at EL0. The value is one `mrs` produced on this
        // thread with only FZ possibly added (traps and rounding mode as read); FZ only changes
        // results on subnormal values (to 0). The guard restores the previous value.
        unsafe { std::arch::asm!("msr fpcr, {}", in(reg) v, options(nomem, nostack, preserves_flags)) };
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = v;
    }
}

/// `v` with flush-to-zero (and, on x86_64, denormals-are-zero) set.
#[inline]
pub(crate) fn flush_bits(v: u64) -> u64 {
    v | BITS
}

/// Whether `v` has every flush bit set (false where the platform has none).
#[inline]
pub(crate) fn flushing(v: u64) -> bool {
    #[cfg(any(target_arch = "x86_64", target_arch = "aarch64"))]
    {
        v & BITS == BITS
    }
    #[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
    {
        let _ = v;
        false
    }
}

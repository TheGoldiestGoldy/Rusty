// SPDX-License-Identifier: GPL-3.0-or-later
//! Flush denormal numbers to zero while audio renders.
//!
//! A filter, reverb or meter that decays towards silence ends up on numbers
//! too small for the processor's fast path, and each operation on them can
//! cost many times more. Silence would then cost more than sound. They are far
//! below anything audible, so the processor treats them as zero instead.

use std::marker::PhantomData;

/// Flushes denormals on this thread until dropped, then restores the thread's
/// previous setting. Realtime-safe: a few instructions, no system call.
pub(crate) struct FlushDenormals {
    previous: control::Word,
    /// The setting belongs to one thread, so the guard must stay on it.
    _thread: PhantomData<*const ()>,
}

impl FlushDenormals {
    #[inline]
    pub(crate) fn new() -> Self {
        let previous = control::read();
        control::write(previous | control::FLUSH);
        Self {
            previous,
            _thread: PhantomData,
        }
    }
}

impl Drop for FlushDenormals {
    #[inline]
    fn drop(&mut self) {
        control::write(self.previous);
    }
}

#[cfg(target_arch = "x86_64")]
mod control {
    use std::arch::asm;

    pub(super) type Word = u32;
    /// MXCSR flush-to-zero (bit 15) and denormals-are-zero (bit 6).
    pub(super) const FLUSH: Word = 1 << 15 | 1 << 6;

    #[inline]
    pub(super) fn read() -> Word {
        let mut word: Word = 0;
        // SAFETY: stores the thread's MXCSR into a valid, writable u32.
        unsafe {
            asm!("stmxcsr [{}]", in(reg) &raw mut word, options(nostack, preserves_flags));
        }
        word
    }

    #[inline]
    pub(super) fn write(word: Word) {
        // SAFETY: loads MXCSR from a valid u32 that came from `read`, with at
        // most the two flush bits added. Rounding and exception masks stay as
        // they were; only denormal operands and results change.
        unsafe {
            asm!("ldmxcsr [{}]", in(reg) &raw const word, options(nostack, preserves_flags));
        }
    }
}

#[cfg(target_arch = "aarch64")]
mod control {
    use std::arch::asm;

    pub(super) type Word = u64;
    /// FPCR flush-to-zero (bit 24).
    pub(super) const FLUSH: Word = 1 << 24;

    #[inline]
    pub(super) fn read() -> Word {
        let word: Word;
        // SAFETY: reads the thread's floating-point control register.
        unsafe { asm!("mrs {}, fpcr", out(reg) word, options(nomem, nostack, preserves_flags)) };
        word
    }

    #[inline]
    pub(super) fn write(word: Word) {
        // SAFETY: `word` came from `read`, with at most the flush bit added.
        unsafe { asm!("msr fpcr, {}", in(reg) word, options(nomem, nostack, preserves_flags)) };
    }
}

#[cfg(not(any(target_arch = "x86_64", target_arch = "aarch64")))]
mod control {
    pub(super) type Word = u32;
    pub(super) const FLUSH: Word = 0;

    #[inline]
    pub(super) fn read() -> Word {
        0
    }

    #[inline]
    pub(super) fn write(_word: Word) {}
}

#[cfg(all(test, any(target_arch = "x86_64", target_arch = "aarch64")))]
mod tests {
    use super::*;
    use std::hint::black_box;

    fn denormal() -> f32 {
        black_box(f32::MIN_POSITIVE) * black_box(0.01)
    }

    #[test]
    fn denormals_flush_only_while_the_guard_lives() {
        assert!(denormal() > 0.0);
        {
            let _flush = FlushDenormals::new();
            assert_eq!(denormal(), 0.0);
            {
                let _nested = FlushDenormals::new();
            }
            assert_eq!(denormal(), 0.0, "a nested guard switched flushing off");
        }
        assert!(denormal() > 0.0);
    }

    #[test]
    fn a_panic_restores_the_previous_setting() {
        let caught = std::panic::catch_unwind(|| {
            let _flush = FlushDenormals::new();
            panic!("render failed");
        });
        assert!(caught.is_err());
        assert!(denormal() > 0.0);
    }
}

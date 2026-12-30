// SPDX-License-Identifier: GPL-3.0-or-later
//! The recordings the native instruments play, embedded in the program.
//!
//! `daw-web-instruments` compiles the same instruments for the website. It has
//! its own module of this name, which returns recordings the browser loaded.
use daw_tines_pcm::PCM;
use std::{hint::black_box, sync::Once};

/// PNO-1: little-endian 16-bit mono.
pub(crate) fn piano() -> &'static [u8] {
    include_bytes!("../assets/mda/piano.i16")
}

/// EPN-1: little-endian 16-bit mono.
pub(crate) fn epiano() -> &'static [u8] {
    include_bytes!("../assets/mda/epiano.i16")
}

/// One of fifteen key zones in one of five velocity layers, softest first:
/// little-endian 16-bit stereo.
pub(crate) fn tines(zone: usize, layer: usize) -> &'static [u8] {
    let i = (layer * 15 + zone) * 8;
    let offset = |n: usize| u32::from_le_bytes(PCM[n..n + 4].try_into().unwrap()) as usize;
    &PCM[offset(i)..offset(i + 4)]
}

/// How alike a region and the one a layer above it are, measured at build time.
pub(crate) fn tines_correlation(zone: usize, layer: usize) -> f32 {
    let i = 75 * 8 + (layer * 15 + zone) * 4;
    f32::from_le_bytes(PCM[i..i + 4].try_into().unwrap())
}

/// The recordings are paged in from the executable on first use. Touch every
/// page once on a helper thread, so the first strikes don't wait for the disk
/// inside the audio callback.
pub(crate) fn warm_tines() {
    static WARM: Once = Once::new();
    crate::process::share_static(PCM);
    WARM.call_once(|| {
        // Without the thread, only the first strikes are slower.
        let _ = std::thread::Builder::new()
            .name("tines-warm".into())
            .spawn(|| {
                for page in PCM.chunks(4096) {
                    black_box(page[0]);
                }
            });
    });
}

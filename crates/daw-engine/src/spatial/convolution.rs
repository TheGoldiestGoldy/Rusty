// SPDX-License-Identifier: GPL-3.0-or-later
//! Direct first partition and uniform FFT tail. An input spectrum for block b
//! first meets the second IR partition in output block b+1. Products using
//! older input spectra are spread over b, leaving only its own product and two
//! transforms at the partition boundary. The first 256 taps run sample by sample.
use realfft::{ComplexToReal, RealFftPlanner, RealToComplex, num_complex::Complex32};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

pub(super) const P: usize = 256;
const FFT: usize = 2 * P;
const BINS: usize = P + 1;
const _: () = assert!(P >= crate::engine::LIVE_SWAP_FADE_FRAMES as usize);
type Spectrum = [Complex32; BINS];

pub(super) struct Convolution {
    first: [f32; P],
    recent: [f32; P],
    at: usize,
    forward: Arc<dyn RealToComplex<f32>>,
    inverse: Arc<dyn ComplexToReal<f32>>,
    fft_scratch: Vec<Complex32>,
    time: [f32; FFT],
    sum: Spectrum,
    ir_tail: Arc<[Spectrum]>,
    // The backing store is uniquely owned during ordinary playback. During
    // the one live overlap it is immutable, borrowed by exactly two racks.
    history: Option<Arc<[Spectrum]>>,
    // The retiring rack owns the placeholder allocated for its replacement;
    // that memory is freed by the ordinary non-callback retirement path.
    standby: Option<Arc<[Spectrum]>>,
    shared: bool,
    shadow_slot: Option<usize>,
    shadow: Spectrum,
    newest: usize,
    filled: usize,
    identity: u64,
    next_old_partition: usize,
    tail: [f32; P],
    overlap: [f32; P],
}

impl Convolution {
    pub(super) fn new(ir: &[f32]) -> Self {
        let mut hasher = DefaultHasher::new();
        ir.len().hash(&mut hasher);
        for &sample in ir {
            sample.to_bits().hash(&mut hasher);
        }
        let identity = hasher.finish();
        let mut planner = RealFftPlanner::new();
        let forward = planner.plan_fft_forward(FFT);
        let inverse = planner.plan_fft_inverse(FFT);
        let mut fft_scratch =
            vec![Complex32::ZERO; forward.get_scratch_len().max(inverse.get_scratch_len())];
        let mut first = [0.0; P];
        let prefix = &ir[..ir.len().min(P)];
        first[..prefix.len()].copy_from_slice(prefix);
        let ir_tail: Arc<[Spectrum]> = ir
            .chunks(P)
            .skip(1)
            .map(|part| {
                let mut time = [0.0; FFT];
                for (dst, src) in time.iter_mut().zip(part) {
                    *dst = *src / FFT as f32;
                }
                let mut bins = [Complex32::ZERO; BINS];
                forward
                    .process_with_scratch(&mut time, &mut bins, &mut fft_scratch)
                    .unwrap();
                bins
            })
            .collect();
        Self {
            first,
            recent: [0.0; P],
            at: 0,
            forward,
            inverse,
            fft_scratch,
            time: [0.0; FFT],
            sum: [Complex32::ZERO; BINS],
            history: Some(vec![[Complex32::ZERO; BINS]; ir_tail.len()].into()),
            ir_tail,
            standby: None,
            shared: false,
            shadow_slot: None,
            shadow: [Complex32::ZERO; BINS],
            newest: 0,
            filled: 0,
            identity,
            next_old_partition: 1,
            tail: [0.0; P],
            overlap: [0.0; P],
        }
    }

    pub(super) fn same_impulse(&self, other: &Self) -> bool {
        self.identity == other.identity && self.ir_tail.len() == other.ir_tail.len()
    }

    pub(super) fn share_coefficients_with(&mut self, other: &Self) {
        self.ir_tail = Arc::clone(&other.ir_tail);
    }

    pub(super) fn reset(&mut self) {
        self.recent.fill(0.0);
        self.tail.fill(0.0);
        self.overlap.fill(0.0);
        self.sum.fill(Complex32::ZERO);
        self.newest = 0;
        self.filled = 0;
        self.next_old_partition = 1;
        self.at = 0;
        self.shadow_slot = None;
    }

    pub(super) fn adopt(&mut self, old: &mut Self) -> bool {
        if !self.same_impulse(old) {
            return false;
        }
        if self.shared || old.shared || old.standby.is_some() {
            return false;
        }
        let Some(old_history) = &old.history else {
            return false;
        };
        if Arc::strong_count(old_history) != 1 || self.history.is_none() {
            return false;
        }

        // Preserve the fresh buffer by moving it to the retiring graph.
        // Cloning a single Arc retains the old contents without copying them.
        old.standby = self.history.replace(Arc::clone(old_history));
        self.shared = true;
        old.shared = true;
        self.recent = old.recent;
        self.at = old.at;
        self.newest = old.newest;
        self.filled = old.filled;
        self.tail = old.tail;
        self.overlap = old.overlap;
        self.sum = old.sum;
        self.next_old_partition = old.next_old_partition;
        true
    }

    pub(super) fn finish_overlap(&mut self, old: &mut Self) -> bool {
        if !self.shared || !old.shared {
            return false;
        }
        let (Some(current), Some(previous)) = (&mut self.history, &old.history) else {
            return false;
        };
        // This is the proof that taking/dropping previous cannot free the
        // spectra: current holds a different strong reference to this exact
        // Arc and neither side publishes one outside the fading pair.
        if !Arc::ptr_eq(current, previous) || Arc::strong_count(current) != 2 {
            return false;
        }
        drop(old.history.take()); // The live rack holds the other strong reference.
        if let Some(slot) = self.shadow_slot.take()
            && let Some(owned) = Arc::get_mut(current)
        {
            owned[slot] = self.shadow;
        }
        self.shared = false;
        old.shared = false;
        old.shadow_slot = None;
        true
    }

    #[inline]
    pub(super) fn frame(&mut self, input: f32) -> f32 {
        self.recent[self.at] = input;
        let (early, late) = self.recent.split_at(self.at + 1);
        let (prefix, suffix) = self.first.split_at(self.at + 1);
        let output =
            Self::direct_dot(early, prefix) + Self::direct_dot(late, suffix) + self.tail[self.at];
        self.at += 1;
        self.accumulate_older_partitions();
        if self.at == P {
            self.at = 0;
            if !self.ir_tail.is_empty() {
                self.prepare_next_tail_block();
            }
        }
        output
    }
    #[inline]
    fn direct_dot(samples: &[f32], taps: &[f32]) -> f32 {
        let (prefix, blocks) = samples.as_rchunks::<4>();
        let (coefficients, suffix) = taps.as_chunks::<4>();
        let mut sum = [0.0; 4];
        for (samples, gains) in blocks.iter().rev().zip(coefficients) {
            sum[0] += samples[3] * gains[0];
            sum[1] += samples[2] * gains[1];
            sum[2] += samples[1] * gains[2];
            sum[3] += samples[0] * gains[3];
        }
        let edge = prefix
            .iter()
            .rev()
            .zip(suffix)
            .map(|(x, h)| x * h)
            .sum::<f32>();
        ((sum[0] + sum[1]) + (sum[2] + sum[3])) + edge
    }

    #[inline]
    fn accumulate_partition(sum: &mut Spectrum, h: &Spectrum, x: &Spectrum) {
        for ((sum, &h), &x) in sum.iter_mut().zip(h).zip(x) {
            *sum += h * x;
        }
    }

    #[inline]
    fn accumulate_older_partitions(&mut self) {
        let n = self.ir_tail.len();
        let old_count = self.filled.min(n.saturating_sub(1));
        let end = self.at * old_count / P;
        if self.next_old_partition > end {
            return;
        }
        let Some(history) = self.history.as_deref() else {
            return;
        };
        let old_spectrum = |source| {
            if self.shadow_slot == Some(source) {
                &self.shadow
            } else {
                &history[source]
            }
        };
        let partitions = &self.ir_tail[self.next_old_partition..=end];
        for (offset, h) in partitions.iter().enumerate() {
            let j = self.next_old_partition + offset;
            let source = if j <= self.newest {
                self.newest - j
            } else {
                n + self.newest - j
            };
            Self::accumulate_partition(&mut self.sum, h, old_spectrum(source));
        }
        self.next_old_partition = end + 1;
    }

    fn prepare_next_tail_block(&mut self) {
        self.time[..P].copy_from_slice(&self.recent);
        self.time[P..].fill(0.0);
        // Even when unique, use shadow as FFT output scratch. While shared,
        // keep the same output in this slot rather than touching the ring.
        if self
            .forward
            .process_with_scratch(&mut self.time, &mut self.shadow, &mut self.fft_scratch)
            .is_err()
        {
            return;
        }
        if self.shared {
            // The engine renders at most one partition during the overlap.
            debug_assert!(self.shadow_slot.is_none());
            self.shadow_slot = Some(self.newest);
        } else if let Some(history) = self.history.as_mut().and_then(Arc::get_mut) {
            history[self.newest] = self.shadow;
        }
        Self::accumulate_partition(&mut self.sum, &self.ir_tail[0], &self.shadow);
        if self
            .inverse
            .process_with_scratch(&mut self.sum, &mut self.time, &mut self.fft_scratch)
            .is_err()
        {
            self.time.fill(0.0);
        }
        for (at, (low, high)) in self.time[..P].iter().zip(&self.time[P..]).enumerate() {
            self.tail[at] = *low + self.overlap[at];
            self.overlap[at] = *high;
        }
        let n = self.ir_tail.len();
        self.filled = (self.filled + 1).min(n);
        self.newest = (self.newest + 1) % n;
        self.sum.fill(Complex32::ZERO);
        self.next_old_partition = 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const FADE: usize = crate::engine::LIVE_SWAP_FADE_FRAMES as usize;
    fn generated_ir(len: usize) -> Vec<f32> {
        let mut seed = 0x321f57a9_u32;
        (0..len)
            .map(|i| {
                seed ^= seed << 13;
                seed ^= seed >> 17;
                seed ^= seed << 5;
                let noise = (seed >> 8) as f32 / 8_388_608.0 - 1.0;
                if i == 0 {
                    0.375
                } else {
                    0.1 * noise * (-6.9 * i as f32 / len as f32).exp()
                }
            })
            .collect()
    }

    #[test]
    fn convolution_handoff_preserves_live_history_until_retirement() {
        const SWAPS: usize = 12;
        let ir = generated_ir(13 * P + 11);
        let mut different_ir = ir.clone();
        different_ir[5 * P] += 0.125;
        let mut active = Box::new(Convolution::new(&ir));
        let mut oracle = Convolution::new(&ir);
        let scripted = [
            1,
            P - 2,
            P - 1,
            P,
            P + 1,
            2 * P - 1,
            2 * P,
            3 * P,
            1,
            P - 1,
            P,
            2 * P + 3,
        ];
        let mut pending: Vec<_> = (0..SWAPS)
            .map(|_| Box::new(Convolution::new(&ir)))
            .collect();
        let mut retired = Vec::with_capacity(SWAPS);
        let cancelled = Box::new(Convolution::new(&ir));
        let mut mismatched = Box::new(Convolution::new(&different_ir));
        let mut changed_oracle = Convolution::new(&different_ir);
        // A prepared but skipped install is discarded on the owner/control side.
        drop(cancelled);
        let mut timestep = 0;
        let mut boundaries = 0;
        assert_no_alloc::assert_no_alloc(|| {
            for _ in 0..(ir.len() + 2 * P) {
                let x = (timestep as f32 * 0.179).sin() * 0.25;
                assert_eq!(active.frame(x).to_bits(), oracle.frame(x).to_bits());
                timestep += 1;
            }
            // Verify mismatched same-size IR leaves both ownership and DSP state alone.
            assert!(!mismatched.adopt(&mut active));
            assert_eq!(Arc::strong_count(active.history.as_ref().unwrap()), 1);
            assert_eq!(Arc::strong_count(mismatched.history.as_ref().unwrap()), 1);
            for i in 0..(2 * P + 1) {
                let x = (i as f32 * 0.075).cos() * 0.375;
                assert_eq!(
                    mismatched.frame(x).to_bits(),
                    changed_oracle.frame(x).to_bits()
                );
            }
            for (pre, incoming) in scripted.iter().zip(&mut pending) {
                for _ in 0..*pre {
                    let x = (timestep as f32 * 0.179).sin() * 0.25;
                    assert_eq!(active.frame(x).to_bits(), oracle.frame(x).to_bits());
                    timestep += 1;
                }
                assert!(incoming.adopt(&mut active));
                assert_eq!(Arc::strong_count(incoming.history.as_ref().unwrap()), 2);
                assert!(incoming.shadow_slot.is_none() && active.shadow_slot.is_none());
                let mut old_boundaries = 0;
                let mut new_boundaries = 0;
                for step in 0..FADE {
                    let x = (timestep as f32 * 0.179).sin() * 0.25;
                    let old_before = active.shadow_slot.is_some();
                    let new_before = incoming.shadow_slot.is_some();
                    let new = incoming.frame(x);
                    let old = active.frame(x);
                    let y = oracle.frame(x);
                    assert_eq!(new.to_bits(), y.to_bits());
                    assert_eq!(old.to_bits(), y.to_bits());
                    let weight = step as f32 / FADE as f32;
                    assert_eq!((old + (new - old) * weight).to_bits(), y.to_bits());
                    old_boundaries += usize::from(!old_before && active.shadow_slot.is_some());
                    new_boundaries += usize::from(!new_before && incoming.shadow_slot.is_some());
                    timestep += 1;
                }
                assert_eq!(old_boundaries, 1);
                assert_eq!(new_boundaries, 1);
                assert!(incoming.finish_overlap(&mut active));
                assert!(active.history.is_none());
                assert!(active.standby.is_some());
                assert_eq!(Arc::strong_count(incoming.history.as_ref().unwrap()), 1);
                boundaries += old_boundaries + new_boundaries;
                std::mem::swap(&mut active, incoming);
            }
            // A dirty reset must ignore the retained spectra and match fresh.
            retired.push(pending.pop().unwrap());
            active.reset();
            oracle.reset();
            for _ in 0..(ir.len() + 2 * P) {
                let x = (timestep as f32 * 0.179).sin() * 0.25;
                assert_eq!(active.frame(x).to_bits(), oracle.frame(x).to_bits());
                timestep += 1;
            }
        });
        assert_eq!(boundaries, SWAPS * 2);
        // Pending contains 11 retired boxes; one remains in the retained queue.
        assert!(
            pending
                .iter()
                .chain(&retired)
                .all(|item| item.history.is_none())
        );
    }

    #[test]
    fn convolution_fading_branches_use_independent_partitions_at_the_boundary() {
        for fade in [0, 1, FADE] {
            let ir = generated_ir(5 * P + 11);
            let mut old = Convolution::new(&ir);
            let mut incoming = Convolution::new(&ir);
            let mut old_oracle = Convolution::new(&ir);
            let mut new_oracle = Convolution::new(&ir);
            let warm = 8 * P + P - 1;
            assert_no_alloc::assert_no_alloc(|| {
                for i in 0..warm {
                    let x = (i as f32 * 0.19).sin();
                    assert_eq!(old.frame(x).to_bits(), old_oracle.frame(x).to_bits());
                    new_oracle.frame(x);
                }
                assert_eq!(old.at, P - 1);
                assert!(incoming.adopt(&mut old));
                for i in 0..fade {
                    let input_a = (i as f32 * 0.11).sin() * 0.33;
                    let input_b = (i as f32 * 0.19).cos() * 0.2;
                    assert_eq!(
                        old.frame(input_a).to_bits(),
                        old_oracle.frame(input_a).to_bits()
                    );
                    assert_eq!(
                        incoming.frame(input_b).to_bits(),
                        new_oracle.frame(input_b).to_bits()
                    );
                }
                assert_eq!(incoming.shadow_slot.is_some(), fade > 0);
                assert!(incoming.finish_overlap(&mut old));
                assert!(old.history.is_none());
                assert!(old.standby.is_some());
                for i in 0..3 * P {
                    let x = (i as f32 * 0.17).cos() * 0.19;
                    assert_eq!(incoming.frame(x).to_bits(), new_oracle.frame(x).to_bits());
                }
            });
        }
    }

    #[test]
    fn convolution_zero_delay_matches_direct_reference() {
        let ir = generated_ir(5 * P + 7);
        let mut device = Convolution::new(&ir);
        let mut waveform = vec![0.0; 16 * P + 7];
        for (i, sample) in waveform[..(9 * P + 13)].iter_mut().enumerate() {
            *sample = 0.6 * (i as f32 * 0.19).sin();
        }
        let mut worst = 0.0_f64;
        assert_no_alloc::assert_no_alloc(|| {
            for (i, &x) in waveform.iter().enumerate() {
                let expected: f64 = ir
                    .iter()
                    .take(i + 1)
                    .enumerate()
                    .map(|(k, &h)| f64::from(h) * f64::from(waveform[i - k]))
                    .sum();
                worst = worst.max((f64::from(device.frame(x)) - expected).abs());
            }
        });
        assert!(worst <= 1e-5);
        device.reset();
        let first_wet = device.frame(1.0);
        assert_eq!(first_wet, ir[0]);
        for &expected in &ir[1..] {
            assert!((device.frame(0.0) - expected).abs() <= 1e-5);
        }
    }
}

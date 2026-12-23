"""Small deterministic DSP utilities; no external runtime dependencies.

Reconstruction measurement is a named windowed-sinc estimate, not a certified
BS.1770 meter. Its release gate is cross-checked with independent estimators.
The saturator uses zero-phase half-band interpolation/filtering at 2x or 4x.
"""

from array import array
from functools import lru_cache
import math
import random
import sys

SR = 44100
PEAK_ESTIMATOR = 'rusty-sinc-4x-blackman32-v1'
PEAK_CEILING_DB = -1.0
INTERNAL_CEILING_DB = -1.5


def db(value):
    return 20.0 * math.log10(max(abs(value), 1e-12))


def _sinc(x):
    return 1.0 if abs(x) < 1e-12 else math.sin(math.pi * x) / (math.pi * x)


def _window(x, radius):
    if abs(x) >= radius:
        return 0.0
    return .42 + .5 * math.cos(math.pi * x / radius) + .08 * math.cos(2 * math.pi * x / radius)


@lru_cache(maxsize=16)
def _phase_taps(phase, radius):
    taps = [(j, _sinc(phase - j) * _window(phase - j, radius))
            for j in range(-radius + 1, radius + 1)]
    total = sum(v for _, v in taps)
    return tuple((j, v / total) for j, v in taps if abs(v) > 1e-14)


def reconstructed_peak(signal):
    """Maximum stored or 4x interpolated peak with zero-extended boundaries.

    Block bounds skip only regions whose absolute FIR upper bound cannot beat
    the current maximum. This changes computation cost, not the estimator.
    """
    values = list(signal)
    if not values:
        return 0.0
    if not all(math.isfinite(x) for x in values):
        raise ValueError('Non-finite floating-point audio')
    peak = max(map(abs, values))
    if peak == 0:
        return 0.0
    radius = 16
    padding = radius * 2
    padded = [0.0] * padding + values + [0.0] * padding
    phases = []
    for phase in (.25, .5, .75):
        taps = sorted(_phase_taps(phase, radius), key=lambda p: abs(p[1]), reverse=True)
        tails = [0.0] * len(taps)
        remaining = 0.0
        for i in range(len(taps) - 1, -1, -1):
            tails[i] = remaining
            remaining += abs(taps[i][1])
        phases.append((taps, tails, remaining))
    l1 = max(p[2] for p in phases)
    for start in range(-radius, len(values) + radius, 128):
        end = min(start + 128, len(values) + radius)
        bound = max(map(abs, padded[start + padding - radius + 1:end + padding + radius]))
        if bound * l1 <= peak:
            continue
        for index in range(start, end):
            center = index + padding
            for taps, tails, _ in phases:
                value = 0.0
                for k, (offset, weight) in enumerate(taps):
                    value += padded[center + offset] * weight
                    if abs(value) + tails[k] * bound <= peak:
                        break
                else:
                    peak = max(peak, abs(value))
    return peak


def _upsample2(signal):
    # 31-tap half-band interpolation: original sample positions remain exact.
    taps = _phase_taps(.5, 8)
    data = [0.0] * 8 + list(signal) + [0.0] * 8
    out = array('f', [0.0]) * (len(signal) * 2)
    for i, value in enumerate(signal):
        out[2 * i] = value
        center = i + 8
        out[2 * i + 1] = sum(data[center + j] * w for j, w in taps)
    return out


def _downsample2(signal):
    # Complementary low-pass before decimation. Filter delay is compensated;
    # zero padding keeps transient alignment and the requested frame count.
    taps = _phase_taps(.5, 8)
    data = [0.0] * 18 + list(signal) + [0.0] * 18
    out = array('f')
    for i in range(len(signal) // 2):
        center = 2 * i + 18
        odd = sum(data[center - 2 * j + 1] * w for j, w in taps)
        out.append(.5 * (data[center] + odd))
    return out


def shape(signal, amount):
    """Scalar diagnostic curve; amount=0 is an exact bypass."""
    if amount == 0:
        return signal
    drive = 1.0 + 8.0 * amount
    return math.tanh(signal * drive) / math.tanh(drive)


def saturate(signal, amount, factor=2):
    if amount <= 0:
        return array('f', signal)
    if factor not in (2, 4):
        raise ValueError('Saturation oversampling must be 2 or 4')
    work = _upsample2(signal)
    if factor == 4:
        work = _upsample2(work)
    drive = 1.0 + 8.0 * amount
    normalizer = 1.0 / math.tanh(drive)
    work = array('f', (math.tanh(x * drive) * normalizer for x in work))
    if factor == 4:
        work = _downsample2(work)
    return _downsample2(work)


def finish_float(signal, amount=0.0, processing=True):
    """Remove subsonic DC, process colour, and apply short endpoint tapers."""
    if not signal:
        return array('f')
    pole = math.exp(-2 * math.pi * 5.0 / SR)
    previous = state = 0.0
    clean = array('f')
    for x in signal:
        if not math.isfinite(x):
            raise ValueError('Synthesis produced a non-finite internal state')
        state = x - previous + pole * state
        previous = x
        clean.append(state)
    if processing and amount > 0:
        clean = saturate(clean, amount, 4 if amount >= .25 else 2)
    n = len(clean)
    fade_in, fade_out = SR * .00035, SR * .012
    for i in range(n):
        clean[i] *= min(1.0, i / fade_in) * min(1.0, (n - 1 - i) / fade_out)
    return clean


def pcm16(signal, gain=1.0, seed='quantize', dither=True):
    """Deterministic TPDF dither at final 16-bit conversion; no hard limiter."""
    rng = random.Random(str(seed))  # DevSkim: ignore DS148264
    pcm = array('h')
    n = len(signal)
    for i, value in enumerate(signal):
        x = float(value) * gain * 32767
        if not math.isfinite(x) or abs(x) > 32766:
            raise ValueError('PCM headroom exceeded before quantization')
        if value == 0.0 or i in (0, n - 1):
            quantized = 0
        else:
            quantized = round(x + (rng.random() - rng.random() if dither else 0.0))
        pcm.append(quantized)
    if sys.byteorder != 'little':
        pcm.byteswap()
    return pcm.tobytes()


def decode_pcm(pcm):
    out = array('h', pcm)
    if sys.byteorder != 'little':
        out.byteswap()
    return array('f', (x / 32768.0 for x in out))


def pcm_metrics(pcm):
    signal = decode_pcm(pcm)
    peak = max(map(abs, signal), default=0.0)
    reconstructed = reconstructed_peak(signal)
    rms = math.sqrt(sum(x * x for x in signal) / max(1, len(signal)))
    return {'sample_peak_dbfs': round(db(peak), 6),
            'reconstructed_peak_dbfs': round(db(reconstructed), 6),
            'rms_dbfs': round(db(rms), 6), 'peak_estimator': PEAK_ESTIMATOR}

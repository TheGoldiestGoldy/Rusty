"""Original, standard-library metallic percussion models for alpha.v2.

Open/closed hats share a reproducible cymbal-pair identity. Articulation changes
contact damping and envelopes, while hit_index changes excitation/noise without
retuning the instrument. Velocity/hardness alter relative excitation brightness;
the caller applies the overall velocity gain and export calibration.

Natural cymbals combine a moderate modal bank with an evolving, filtered residual.
This is a physically informed sound-design model, not a nonlinear plate simulation.
The electronic source uses finite odd-harmonic wavetables (14.5 kHz cutoff), with
linear interpolation, rather than discontinuous sampled square waves. The shaker
uses decaying motion energy to control collision rate and collision strength.
No output normalization, distortion, quantization or endpoint fades happen here.
"""

from array import array
from functools import lru_cache
import hashlib
import json
import math
import random

SR = 44100
TAU = 2.0 * math.pi
TABLE_SIZE = 4096
SUPPORTED = ('closed_hat', 'open_hat', 'crash', 'shaker')


def _rng(*parts):
    payload = json.dumps(parts, ensure_ascii=True, separators=(',', ':'))
    return random.Random(int.from_bytes(hashlib.sha256(payload.encode()).digest(), 'big'))  # DevSkim: ignore DS148264


def _family(instrument):
    return 'hat_pair' if instrument in ('closed_hat', 'open_hat') else instrument


@lru_cache(maxsize=64)
def _identity(genre, family, seed, variation):
    r = _rng('metal-identity-v2', genre, family, seed, variation)
    tune = 2.0 ** r.uniform(-.028, .028)
    duration_scale = r.uniform(.91, 1.09)
    count = 24 if family == 'crash' else 20
    low, high = (620., 14200.) if family == 'crash' else (1350., 15500.)
    modes = []
    for k in range(count):
        fraction = (k + r.uniform(.15, .85)) / count
        frequency = low * (high / low) ** fraction * tune
        # Decays are independently distributed: no universal high-mode/faster
        # decay assumption. The articulation supplies additional contact loss.
        loss_scale = r.uniform(.65, 1.30)
        modes.append((frequency, r.uniform(.65, 1.) / math.sqrt(count),
                      loss_scale, r.uniform(-math.pi, math.pi), fraction))
    oscillators = tuple(f * tune * r.uniform(.985, 1.015)
                        for f in (205.3, 369.1, 522.7, 679.3, 815.9, 1051.1))
    shaker_modes = tuple(f * tune * r.uniform(.97, 1.03) for f in (3100., 6400., 10100.))
    return tuple(modes), oscillators, duration_scale, shaker_modes


def describe_identity(genre, instrument, config=None, seed=0, variation=0):
    """Return reproducible body properties, independent of hit and velocity.

    config is accepted for symmetry with other voice modules; identity depends
    on genre/seed/variation, and articulation damping is configured at rendering.
    """
    if instrument not in SUPPORTED:
        raise ValueError(f'Unsupported metallic voice {instrument!r}')
    family = _family(instrument)
    modes, oscillators, scale, shaker_modes = _identity(genre, family, seed, variation)
    return {'family': family,
            'mode_frequencies_hz': list(shaker_modes) if family == 'shaker' else [v[0] for v in modes],
            'electronic_frequencies_hz': [] if family == 'shaker' else list(oscillators),
            'duration_scale': scale, 'shaker_frequencies_hz': list(shaker_modes)}


@lru_cache(maxsize=64)
def _square_table(last_harmonic):
    """Finite Fourier series; its highest sinusoid is explicitly bounded.

    Values are not hard clipped: clipping would recreate removed harmonics.
    A gentle spectral taper reduces Gibbs ringing without changing periodicity.
    """
    out = array('f')
    harmonics = tuple((h, (1.0 - (h / (last_harmonic + 2.0)) ** 2) / h)
                      for h in range(1, last_harmonic + 1, 2))
    for i in range(TABLE_SIZE):
        phase = TAU * i / TABLE_SIZE
        out.append((4.0 / math.pi) * sum(a * math.sin(h * phase) for h, a in harmonics))
    return out


def _oscillators(frequencies, hit_rng):
    result = []
    for frequency in frequencies:
        harmonic = max(1, int(14500. / frequency))
        if harmonic % 2 == 0:
            harmonic -= 1
        result.append([_square_table(harmonic), frequency * TABLE_SIZE / SR,
                       hit_rng.random() * TABLE_SIZE])
    return result


def _osc_sample(oscillators):
    sample = 0.
    for osc in oscillators:
        table, step, phase = osc
        index = int(phase)
        fraction = phase - index
        sample += table[index] + fraction * (table[(index + 1) % TABLE_SIZE] - table[index])
        phase += step
        if phase >= TABLE_SIZE:
            phase -= TABLE_SIZE
        osc[2] = phase
    return sample / math.sqrt(len(oscillators))


def _mode_bank(specs, decay, velocity, strike_position, hardness, hit_rng, closed):
    modes = []
    spectral_drive = .22 + .48 * velocity + .30 * hardness
    for frequency, amplitude, loss, phase, fraction in specs:
        # Off-centre strikes emphasize a different selection of modes. This is
        # smooth excitation weighting, not a claim of a plate-mode eigenfunction.
        strike_weight = .65 + .35 * abs(math.cos((fraction * 5.3 + .3) * math.pi * strike_position))
        bright_weight = (1.0 - .52 * fraction) + spectral_drive * .82 * fraction
        contact = (1.0 - .32 * fraction) if closed else 1.0
        tau = max(.004, decay * loss * contact)
        radius = math.exp(-1.0 / (SR * tau))
        angle = TAU * frequency / SR
        phase += hit_rng.uniform(-.035, .035)
        weight = amplitude * strike_weight * bright_weight * hit_rng.uniform(.965, 1.035)
        modes.append([weight, 2.0 * radius * math.cos(angle), -radius * radius,
                      math.sin(phase - angle) / radius, math.sin(phase)])
    return modes


def _modal_sample(modes):
    sample = 0.
    for mode in modes:
        amplitude, coefficient1, coefficient2, previous, current = mode
        sample += amplitude * current
        mode[3] = current
        mode[4] = coefficient1 * current + coefficient2 * previous
    return sample


def _shaker(genre, config, n, seed, variation, machine, velocity, hit_index,
            strike_position, hardness):
    family = 'shaker'
    _, _, duration_scale, frequencies = _identity(genre, family, seed, variation)
    collisions = _rng('metal-collisions-v2', genre, family, seed, variation, hit_index)
    noise = _rng('metal-noise-v2', genre, family, seed, variation, hit_index)
    modes = []
    for k, frequency in enumerate(frequencies):
        tau = (.0018 + .0013 * k) * duration_scale * (1.2 - .35 * machine)
        radius = math.exp(-1. / (SR * tau))
        angle = TAU * frequency / SR
        modes.append([2 * radius * math.cos(angle), -radius * radius, 0., 0.,
                      math.sin(angle) * (.8 - .16 * k) * (1.0 + .40 * k * (hardness - .5))])
    motion_tau = (.052 + .025 * velocity + .02 * strike_position) * duration_scale
    motion_multiplier = math.exp(-1. / (SR * motion_tau))
    motion = 1.
    rate = (1100. + 2000. * velocity) / SR
    cutoff = min(14500., 3900. + 6200. * (.35 * hardness + .65 * velocity)
                 + 2200. * config['hat'][0])
    a_low = 1. - math.exp(-TAU * 1600. / SR)
    a_top = 1. - math.exp(-TAU * cutoff / SR)
    low = top = smooth = 0.
    out = array('f')
    for i in range(n):
        # Motion energy determines both the likelihood and energy of a grain.
        impulse = 0.
        if collisions.random() < rate * motion:
            impulse = math.sqrt(motion) * collisions.uniform(-1., 1.)
        ring = 0.
        for mode in modes:
            c1, c2, previous, current, strength = mode
            nxt = c1 * current + c2 * previous + impulse * strength
            mode[2], mode[3] = current, nxt
            ring += nxt
        white = noise.uniform(-1., 1.)
        top += a_top * (white - top)
        low += a_low * (top - low)
        texture = top - low
        # Electronic endpoint remains an intentional smoother textured gesture.
        smooth += .12 * (abs(impulse) - smooth)
        synthetic = texture * (motion * .52 + 2.3 * smooth)
        attack = min(1., i / (SR * .0025))
        out.append(attack * ((1. - machine) * .28 * ring + machine * synthetic))
        motion *= motion_multiplier
    return out


def render(genre, instrument, config, n, seed, variation, machine, velocity,
           hit_index, strike_position, hardness):
    """Render unnormalized float samples; machine/velocity/position/hardness 0..1."""
    if instrument not in SUPPORTED:
        raise ValueError(f'Unsupported metallic voice {instrument!r}')
    if velocity == 0:
        return array('f', [0.]) * n
    if instrument == 'shaker':
        return _shaker(genre, config, n, seed, variation, machine, velocity,
                       hit_index, strike_position, hardness)

    family = _family(instrument)
    specs, frequencies, duration_scale, _ = _identity(genre, family, seed, variation)
    hit = _rng('metal-hit-v2', genre, family, seed, variation, hit_index)
    noise = _rng('metal-noise-v2', genre, family, seed, variation, hit_index)
    hat_brightness, hat_decay = config['hat']
    closed = instrument == 'closed_hat'
    crash = instrument == 'crash'
    if crash:
        natural_decay = (.46 + .15 * velocity) * duration_scale
        electronic_decay = .32 + .26 * hat_decay
        bloom_tau = .022 + .048 * (1. - hardness) + .025 * strike_position
    elif closed:
        natural_decay = (.023 + .15 * hat_decay) * duration_scale
        electronic_decay = .018 + .26 * hat_decay
        bloom_tau = .0018
    else:
        natural_decay = (.11 + 1.25 * hat_decay) * duration_scale
        electronic_decay = .11 + 1.25 * hat_decay
        bloom_tau = .007 + .012 * (1. - hardness)

    modes = (_mode_bank(specs, natural_decay, velocity, strike_position, hardness, hit, closed)
             if machine < 1. else [])
    oscillators = _oscillators(frequencies, _rng('metal-osc-v2', genre, family,
                                              seed, variation, hit_index)) if machine > 0 else []
    effective_brightness = .48 * hat_brightness + .34 * velocity + .18 * hardness
    top_frequency = 5500. + 8500. * effective_brightness
    # Two cascaded low-pass poles tame the Nyquist-heavy raw residual. Split
    # lower and upper bands from this same noise realization for coherence.
    a_top = 1. - math.exp(-TAU * top_frequency / SR)
    a_low = 1. - math.exp(-TAU * (900. if crash else 2100.) / SR)
    a_split = 1. - math.exp(-TAU * (3700. if crash else 5000.) / SR)
    top1 = top2 = low = split = metal_low = metal_top = 0.
    a_metal_low = 1. - math.exp(-TAU * (1500. if crash else 3100.) / SR)
    a_metal_top = 1. - math.exp(-TAU * top_frequency / SR)
    # Envelope evolution is deliberately articulation-specific. No requirement
    # that all cymbal articulations exhibit the same rising spectral centroid.
    low_env = high_env = electronic_env = bloom_remainder = contact_env = 1.
    d_low = math.exp(-1. / (SR * natural_decay * (.72 if crash else .84)))
    d_high = math.exp(-1. / (SR * natural_decay * (1.15 if crash else .95)))
    d_electronic = math.exp(-1. / (SR * electronic_decay))
    d_bloom = math.exp(-1. / (SR * bloom_tau))
    d_contact = math.exp(-1. / (SR * (.0013 + .0015 * (1. - hardness))))
    out = array('f')
    attack_frames = SR * (.0013 if crash else .00045)
    for i in range(n):
        white = noise.uniform(-1., 1.)
        top1 += a_top * (white - top1)
        top2 += a_top * (top1 - top2)
        low += a_low * (top2 - low)
        split += a_split * (top2 - split)
        lower = split - low
        upper = top2 - split
        natural = electronic = 0.
        if machine < 1.:
            modal = _modal_sample(modes)
            bloom = 1. - bloom_remainder
            high_weight = ((.24 + .86 * bloom) if crash else (.72 + .28 * bloom))
            wash = (.62 * lower * low_env + (1.1 + .55 * effective_brightness)
                    * upper * high_env * high_weight)
            contact = upper * contact_env * (.12 + .16 * hardness)
            natural = .48 * modal + .95 * wash + contact
        if machine > 0.:
            cluster = _osc_sample(oscillators)
            metal_top += a_metal_top * (cluster - metal_top)
            metal_low += a_metal_low * (metal_top - metal_low)
            metallic = metal_top - metal_low
            electronic = (.65 * metallic + .75 * (top2 - low)) * electronic_env
        attack = min(1., i / attack_frames)
        out.append(attack * ((1. - machine) * natural + machine * electronic))
        low_env *= d_low
        high_env *= d_high
        electronic_env *= d_electronic
        bloom_remainder *= d_bloom
        contact_env *= d_contact
    return out

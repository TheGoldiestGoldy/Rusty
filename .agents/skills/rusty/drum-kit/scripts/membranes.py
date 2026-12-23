"""Original membrane and impact voices for Rusty alpha.v2.

This module returns unnormalised floating-point mono audio. The caller owns
gain calibration, velocity gain, fades, processing, quantisation and export.
Natural-to-Machine is a parameter morph with a common body tuning, rather
than a crossfade between two differently tuned drums. Strike position and
hardness weight excitation; they are bounded design controls, not measured
geometric positions or material constants.

Identity randomness controls tuning and damping for a designed variation.
Hit randomness changes excitation and noise while retaining those resonances.
Velocity changes contact colour, relative mode energy and pitch excursion;
its overall gain is deliberately left to the caller. Snare wires are an
energy-following coloured residual, not a full head/wire collision solver.
The optional wire_coupling switch exposes a diagnostic ablation. No recorded
samples, external DSP code, or third-party dependencies are used.
"""

import math
import random
from array import array

SR = 44100
TAU = 2.0 * math.pi
VOICES = ('kick', 'snare', 'clap', 'low_tom', 'mid_tom', 'high_tom', 'rim', 'perc')


def _rng(genre, instrument, seed, variation, component, hit_index=None):
    key = f'rusty-alpha2/{genre}/{instrument}/{seed}/{variation}/{component}'
    if hit_index is not None:
        key += f'/hit/{hit_index}'
    return random.Random(key)  # DevSkim: ignore DS148264


def describe_identity(genre, instrument, config, seed, variation):
    """Return the stable body identity; no character, velocity or hit input.

    Decays are amplitude e-folding times, not T60 estimates. Designed
    variations may differ in tuning; repeated hits retain this exact identity.
    """
    if instrument not in VOICES:
        raise ValueError(f'Unsupported membrane voice {instrument!r}')
    rng = _rng(genre, instrument, seed, variation, 'body')
    tuning_cents = rng.uniform(-32.0, 32.0)
    tune = 2.0 ** (tuning_cents / 1200.0)
    damping = rng.uniform(.94, 1.06)
    if instrument == 'kick':
        # Rock uses a lower body than the former electronic endpoint. Both
        # endpoints now share it. This is a preset choice, not a realism rule.
        base = config['kick'][0] * (.84 if genre == 'rock' else 1.0)
        decay = .100 + .12 * max(0.0, config['kick'][1] - .37)
        ratios = (1.0, 1.53, 2.16, 2.65)
        decays = (decay, decay * 1.14, decay * .48, decay * .66)
    elif instrument == 'snare':
        base = 181.0 + 24.0 * config['snare'][0]
        decay = .080 + .075 * config['snare'][1]
        ratios = (1.0, 1.59, 2.14, 2.65, 3.92)
        decays = (decay, decay * 1.23, decay * .62, decay * .45, decay * .22)
    elif instrument.endswith('_tom'):
        base = {'low_tom': 93.0, 'mid_tom': 140.0, 'high_tom': 196.0}[instrument]
        decay = {'low_tom': .205, 'mid_tom': .165, 'high_tom': .130}[instrument]
        ratios = (1.0, 1.59, 2.14, 2.65)
        decays = (decay, decay * 1.12, decay * .56, decay * .38)
    elif instrument == 'rim':
        base, ratios = 875.0, (1.0, 1.73, 2.83)
        decays = (.018, .012, .007)
    elif instrument == 'perc':
        base, ratios = 510.0, (1.0, 1.60, 2.51, 3.73)
        decays = (.100, .067, .039, .019)
    else:
        base, ratios, decays = 0.0, (), ()
    ratios = tuple(ratio if index == 0 else ratio * rng.uniform(.995, 1.005)
                   for index, ratio in enumerate(ratios))
    decays = tuple(decay * damping * rng.uniform(.97, 1.03) for decay in decays)
    return {'base_hz': base * tune, 'tuning_cents': tuning_cents,
            'mode_ratios': list(ratios), 'mode_decay_seconds': list(decays)}


def _modes(identity, amplitudes, decay_scale=1.0):
    # State: amplitude, frequency ratio, current envelope, decay multiplier.
    return [[amplitude, ratio, 1.0, math.exp(-1.0 / (SR * decay * decay_scale))]
            for amplitude, ratio, decay in zip(amplitudes, identity['mode_ratios'],
                                                identity['mode_decay_seconds'])]


def _modal(phase, modes):
    sample = 0.0
    for mode in modes:
        sample += mode[0] * mode[2] * math.sin(phase * mode[1])
        mode[2] *= mode[3]
    return sample


def _alpha(frequency):
    return 1.0 - math.exp(-TAU * frequency / SR)


def _hit_controls(genre, instrument, seed, variation, hit_index, machine,
                  strike_position, hardness):
    rng = _rng(genre, instrument, seed, variation, 'contact', hit_index)
    natural = 1.0 - machine
    position = min(1.0, max(0.0, strike_position + rng.uniform(-.025, .025) * natural))
    hard = min(1.0, max(0.0, hardness + rng.uniform(-.035, .035) * natural))
    impact = 1.0 + rng.uniform(-.025, .025) * natural
    return position, hard, impact


def _kick_or_tom(genre, instrument, config, n, seed, variation, machine,
                 velocity, hit_index, strike_position, hardness):
    identity = describe_identity(genre, instrument, config, seed, variation)
    position, hard, impact = _hit_controls(genre, instrument, seed, variation,
                                          hit_index, machine, strike_position, hardness)
    rng = _rng(genre, instrument, seed, variation, 'impact-noise', hit_index)
    base = identity['base_hz']
    natural = 1.0 - machine
    excitation = (.32 + .68 * math.sqrt(velocity)) * (.65 + .70 * hard)
    is_kick = instrument == 'kick'
    if is_kick:
        # Fundamental, loaded-head component and shorter shell/head components.
        amplitudes = (.91 * (1.0 - .10 * position),
                      .115 * natural * (.40 + position) * excitation,
                      .073 * natural * excitation,
                      .037 * natural * (.35 + position) * excitation)
        target_decay = ((1.0 - machine) * identity['mode_decay_seconds'][0]
                        + machine * (.100 + .13 * config['kick'][1]))
        decay_scale = target_decay / identity['mode_decay_seconds'][0]
        drop = (natural * base * .34 + machine * config['kick'][2] * 175.0)
        drop *= .35 + .65 * velocity
        glide_seconds = .010 * natural + .022 * machine
        # A smaller, slower circuit-inspired pitch relaxation. Integrated with
        # the initial jump and shared by every partial; not an 808 emulation.
        sigh = machine * base * .065 * velocity
        impact_seconds = .0038 - .0020 * hard
        noise_gain = (.15 + .16 * config['kick'][2]) * excitation * impact
        air_gain = .055 * natural
    else:
        amplitudes = (.79 * (1.0 - .13 * position),
                      .22 * natural * (.40 + position) * excitation,
                      .105 * natural * excitation,
                      .045 * natural * (.35 + position) * excitation)
        decay_scale = 1.0 - .20 * machine
        drop = base * (.075 * natural + .20 * machine) * (.35 + .65 * velocity)
        glide_seconds = .014 * natural + .022 * machine
        sigh = 0.0
        impact_seconds = .0048 - .0026 * hard
        noise_gain = (.17 * natural + .08 * machine) * excitation * impact
        air_gain = .028 * natural
    modes = _modes(identity, amplitudes, decay_scale)
    out = array('f')
    phase = low_air = low_body = low_bright = 0.0
    a_air = _alpha(250.0)
    a_body = _alpha(750.0 + 450.0 * position)
    a_bright = _alpha(2600.0 + 4400.0 * hard + 1800.0 * velocity)
    drop_envelope = sigh_envelope = contact_envelope = air_envelope = 1.0
    drop_mul = math.exp(-1.0 / (SR * glide_seconds))
    sigh_mul = math.exp(-1.0 / (SR * .075))
    contact_mul = math.exp(-1.0 / (SR * impact_seconds))
    air_mul = math.exp(-1.0 / (SR * .022))
    base_step, drop_step, sigh_step = (TAU * f / SR for f in (base, drop, sigh))
    for index in range(n):
        phase += base_step + drop_step * drop_envelope + sigh_step * sigh_envelope
        drop_envelope *= drop_mul
        sigh_envelope *= sigh_mul
        white = rng.uniform(-1.0, 1.0)
        low_air += a_air * (white - low_air)
        low_body += a_body * (white - low_body)
        low_bright += a_bright * (white - low_bright)
        contact = (low_bright - low_body) * noise_gain * contact_envelope
        air = low_air * air_gain * air_envelope
        sample = _modal(phase, modes) + contact + air
        out.append(sample)
        contact_envelope *= contact_mul
        air_envelope *= air_mul
    return out


def _snare(genre, config, n, seed, variation, machine, velocity, hit_index,
           strike_position, hardness, wire_coupling):
    identity = describe_identity(genre, 'snare', config, seed, variation)
    position, hard, impact = _hit_controls(genre, 'snare', seed, variation,
                                          hit_index, machine, strike_position, hardness)
    rng = _rng(genre, 'snare', seed, variation, 'wire-noise', hit_index)
    contact_rng = _rng(genre, 'snare', seed, variation, 'stick-noise', hit_index)
    natural = 1.0 - machine
    brightness, preset_decay = config['snare']
    excitation = (.25 + .75 * math.sqrt(velocity)) * (.65 + .70 * hard)
    amplitudes = (.49 * (1.0 - .18 * position),
                  (.17 * natural + .075 * machine) * (.55 + position) * excitation,
                  .115 * natural * excitation,
                  .064 * natural * (.35 + position) * excitation,
                  .032 * natural * excitation)
    modes = _modes(identity, amplitudes, 1.0 - .30 * machine)
    base_step = TAU * identity['base_hz'] / SR
    pitch_drop = base_step * (.025 + .060 * velocity) * natural
    glide, glide_mul = 1.0, math.exp(-1.0 / (SR * .009))
    # Follow the physical model's *actual head energy*. A fast attack and a
    # longer release approximate contact persistence, with a bounded threshold.
    energy = 0.0
    follow_attack = 1.0 - math.exp(-1.0 / (SR * .0007))
    follow_release = 1.0 - math.exp(-1.0 / (SR * (.012 + .020 * preset_decay)))
    threshold = .0002 * (1.0 - velocity)
    wire_gain = (.90 + .80 * brightness) * (.65 + .35 * excitation)
    electronic_env = 1.0
    electronic_mul = math.exp(-1.0 / (SR * (.043 + .145 * preset_decay)))
    contact_env, contact_mul = 1.0, math.exp(-1.0 / (SR * (.0040 - .0020 * hard)))
    rim_env, rim_mul = 1.0, math.exp(-1.0 / (SR * .014))
    rim_gain = natural * (.012 + .115 * position * position) * excitation
    rim_ratio = 4.65
    a_low = _alpha(800.0 + 650.0 * brightness)
    a_mid = _alpha(3100.0 + 2200.0 * hard)
    a_high = _alpha(6500.0 + 4300.0 * brightness + 1900.0 * velocity)
    a_contact = _alpha(3700.0 + 6500.0 * hard)
    wire_low = wire_mid = wire_high = stick_low = 0.0
    phase = 0.0
    out = array('f')
    for index in range(n):
        phase += base_step + pitch_drop * glide
        glide *= glide_mul
        head = _modal(phase, modes)
        head_energy = head * head
        coefficient = follow_attack if head_energy > energy else follow_release
        energy += coefficient * (head_energy - energy)
        coupled_envelope = 1.78 * math.sqrt(max(0.0, energy - threshold))
        # The ablation uses the existing independently decaying envelope.
        wire_envelope = (natural * coupled_envelope + machine * electronic_env
                         if wire_coupling else electronic_env)
        white = rng.uniform(-1.0, 1.0)
        wire_low += a_low * (white - wire_low)
        wire_mid += a_mid * (white - wire_mid)
        wire_high += a_high * (white - wire_high)
        # The middle band supplies rattle; high residual supplies crispness.
        wire = ((.75 - .20 * brightness) * (wire_mid - wire_low)
                + (.40 + .30 * brightness) * (wire_high - wire_mid))
        wire *= wire_gain * wire_envelope
        stick_white = contact_rng.uniform(-1.0, 1.0)
        stick_low += a_contact * (stick_white - stick_low)
        stick = stick_low * (.15 + .13 * hard) * excitation * impact * contact_env
        rim = rim_gain * rim_env * (math.sin(phase * rim_ratio)
                                    + .32 * math.sin(phase * rim_ratio * 1.69))
        out.append(head + wire + stick + rim)
        electronic_env *= electronic_mul
        contact_env *= contact_mul
        rim_env *= rim_mul
    return out


def _clap(genre, config, n, seed, variation, machine, velocity, hit_index,
          strike_position, hardness):
    identity_rng = _rng(genre, 'clap', seed, variation, 'cluster')
    hit_rng = _rng(genre, 'clap', seed, variation, 'contact', hit_index)
    noise_rng = _rng(genre, 'clap', seed, variation, 'noise', hit_index)
    natural = 1.0 - machine
    hard = min(1.0, max(0.0, hardness + natural * hit_rng.uniform(-.03, .03)))
    spacing = identity_rng.uniform(.95, 1.05)
    onsets = [0.0, .0115 * spacing, .0255 * spacing, .0395 * spacing]
    onsets = [onset + (0.0 if index == 0 else natural * hit_rng.uniform(-.0008, .0008))
              for index, onset in enumerate(onsets)]
    amplitudes = (.85, 1.0, .82, .60 * machine)
    widths = (.0075, .009, .013, .013)
    bursts = []
    for onset, amplitude, width in zip(onsets, amplitudes, widths):
        width *= (1.20 - .40 * hard) * (.90 + .10 * velocity)
        bursts.append([round(onset * SR), amplitude,
                       math.exp(-1.0 / (SR * width)), 0.0])
    low = high = 0.0
    a_low = _alpha(580.0 + 450.0 * strike_position)
    a_high = _alpha(3100.0 + 3400.0 * hard + 1600.0 * velocity)
    tail_start = round(.024 * SR)
    tail_decay = .049 + .060 * config['snare'][1] + .010 * machine
    tail_env = 0.0
    tail_mul = math.exp(-1.0 / (SR * tail_decay))
    excitation = .48 + .52 * math.sqrt(velocity)
    out = array('f')
    for index in range(n):
        envelope = 0.0
        for burst in bursts:
            if index == burst[0]:
                burst[3] = burst[1]
            if index >= burst[0]:
                contact_attack = min(1.0, (index - burst[0]) / (SR * .00035))
                envelope += burst[3] * contact_attack
                burst[3] *= burst[2]
        if index == tail_start:
            tail_env = .30
        tail_attack = min(1.0, max(0.0, (index - tail_start) / (SR * .006)))
        white = noise_rng.uniform(-1.0, 1.0)
        low += a_low * (white - low)
        high += a_high * (white - high)
        out.append((high - low) * (envelope + tail_env * tail_attack) * excitation)
        tail_env *= tail_mul
    return out


def _accessory(genre, instrument, config, n, seed, variation, machine, velocity,
               hit_index, strike_position, hardness):
    identity = describe_identity(genre, instrument, config, seed, variation)
    position, hard, impact = _hit_controls(genre, instrument, seed, variation,
                                          hit_index, machine, strike_position, hardness)
    rng = _rng(genre, instrument, seed, variation, 'impact-noise', hit_index)
    excitation = (.30 + .70 * math.sqrt(velocity)) * (.65 + .70 * hard)
    if instrument == 'rim':
        amplitudes = (.59, .29 * excitation * (.70 + .40 * position), .17 * excitation)
        decay_scale = 1.0 - .20 * machine
        contact_seconds = .0025 - .0014 * hard
    else:
        amplitudes = (.61, .26 * excitation * (.60 + .55 * position),
                      .12 * excitation, .055 * excitation)
        decay_scale = 1.0 - .18 * machine
        contact_seconds = .0060 - .0030 * hard
    modes = _modes(identity, amplitudes, decay_scale)
    phase, step = 0.0, TAU * identity['base_hz'] / SR
    pitch = .025 * velocity if instrument == 'perc' else 0.0
    pitch_env, pitch_mul = 1.0, math.exp(-1.0 / (SR * .012))
    contact_env, contact_mul = 1.0, math.exp(-1.0 / (SR * contact_seconds))
    low = high = 0.0
    a_low = _alpha(1400.0 if instrument == 'rim' else 650.0)
    a_high = _alpha(3200.0 + 5700.0 * hard)
    out = array('f')
    for index in range(n):
        phase += step * (1.0 + pitch * pitch_env)
        white = rng.uniform(-1.0, 1.0)
        low += a_low * (white - low)
        high += a_high * (white - high)
        contact = (high - low) * (.17 + .10 * machine) * excitation * impact * contact_env
        out.append(_modal(phase, modes) + contact)
        contact_env *= contact_mul
        pitch_env *= pitch_mul
    return out


def render(genre, instrument, config, n, seed, variation, machine, velocity,
           hit_index, strike_position, hardness, *, wire_coupling=True):
    """Render an original voice to array('f') at 44.1 kHz.

    machine, velocity, strike_position and hardness use 0..1. The host applies
    velocity's overall gain; this module handles its timbral consequences.
    Zero velocity produces exact silence. Validation of genre/seed/variation
    belongs to the public engine; basic signal-domain validation remains here.
    """
    if instrument not in VOICES:
        raise ValueError(f'Unsupported membrane voice {instrument!r}')
    if isinstance(n, bool) or not isinstance(n, int) or n < 0:
        raise ValueError('n must be a nonnegative integer frame count')
    for name, value in (('machine', machine), ('velocity', velocity),
                        ('strike_position', strike_position), ('hardness', hardness)):
        if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) or not 0 <= value <= 1:
            raise ValueError(f'{name} must be a finite number from 0 to 1')
    if velocity == 0:
        return array('f', [0.0]) * n
    if instrument == 'kick' or instrument.endswith('_tom'):
        return _kick_or_tom(genre, instrument, config, n, seed, variation, machine,
                            velocity, hit_index, strike_position, hardness)
    if instrument == 'snare':
        return _snare(genre, config, n, seed, variation, machine, velocity, hit_index,
                      strike_position, hardness, wire_coupling)
    if instrument == 'clap':
        return _clap(genre, config, n, seed, variation, machine, velocity, hit_index,
                     strike_position, hardness)
    return _accessory(genre, instrument, config, n, seed, variation, machine,
                      velocity, hit_index, strike_position, hardness)

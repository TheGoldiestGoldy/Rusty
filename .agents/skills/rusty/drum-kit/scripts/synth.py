#!/usr/bin/env python3
"""Rusty alpha.v2: deterministic procedural drums and verified offline exports."""

import argparse
import hashlib
import json
import math
import re
import sys
import wave
import zipfile
from array import array
from functools import lru_cache
from pathlib import Path

SCRIPT_DIR = Path(__file__).resolve().parent
if str(SCRIPT_DIR) not in sys.path:
    sys.path.insert(0, str(SCRIPT_DIR))
import dsp
import membranes
import metallic

ENGINE_VERSION = '0.3.0-alpha.2'
RELEASE_LABEL = 'alpha.v2'
SR = 44100
SAMPLE_PEAK = .88  # compatibility: an upper bound, not per-file normalization
GENRES = {
    'hip-hop': {'kick': (57, .51, .32), 'snare': (.24, .33), 'hat': (.48, .07), 'dist': .06},
    'trap': {'kick': (47, .69, .25), 'snare': (.37, .27), 'hat': (.7, .045), 'dist': .13},
    'house': {'kick': (60, .40, .65), 'snare': (.37, .24), 'hat': (.60, .08), 'dist': .04},
    'techno': {'kick': (49, .55, .70), 'snare': (.41, .24), 'hat': (.62, .07), 'dist': .15},
    'drum-and-bass': {'kick': (63, .28, .58), 'snare': (.62, .23), 'hat': (.68, .06), 'dist': .12},
    'lo-fi': {'kick': (53, .42, .30), 'snare': (.28, .28), 'hat': (.35, .08), 'dist': .18},
    'rock': {'kick': (73, .37, .55), 'snare': (.56, .42), 'hat': (.44, .12), 'dist': .05},
    'industrial': {'kick': (46, .52, .78), 'snare': (.76, .35), 'hat': (.77, .12), 'dist': .38},
}
INSTRUMENTS = ('kick', 'snare', 'clap', 'closed_hat', 'open_hat', 'low_tom',
               'mid_tom', 'high_tom', 'rim', 'shaker', 'perc', 'crash')
DURATIONS = {'kick': .9, 'snare': .75, 'clap': .52, 'closed_hat': .23,
             'open_hat': 1.2, 'low_tom': 1.1, 'mid_tom': .9, 'high_tom': .7,
             'rim': .18, 'shaker': .35, 'perc': .55, 'crash': 3.0}
# The canonical full-strength strike establishes one gain for its whole family.
# A fixed reserve preserves that gain when adding variations/layers/round robins.
REFERENCE_PEAKS = {'kick': .80, 'snare': .80, 'clap': .76, 'closed_hat': .64,
                   'open_hat': .65, 'low_tom': .76, 'mid_tom': .74,
                   'high_tom': .72, 'rim': .68, 'shaker': .56, 'perc': .70, 'crash': .64}
FAMILY_RESERVE = .80
MAX_SAMPLES = 1152
PREVIEW_BPM = 120
PREVIEW_BARS = 10
PREVIEW_SECONDS = 20
STEPS_PER_BAR = 16
PATTERN_ID = 'classic-rock-v1'
PATTERN_EVENTS = tuple(sorted(
    [('kick', step, .50) for step in (0, 8)]
    + [('snare', step, .40) for step in (4, 12)]
    + [('closed_hat', step, .09 if step % 4 == 0 else .065)
       for step in range(0, 16, 2)], key=lambda event: (event[1], event[0])))
SOURCE_FILES = ('dsp.py', 'membranes.py', 'metallic.py', 'synth.py')
DIAGNOSTIC_FILES = ('voices_24s.wav', 'dynamics_12s.wav')
shape = dsp.shape


def _sha256(path):
    return hashlib.sha256(Path(path).read_bytes()).hexdigest()


def engine_sources():
    return {name: _sha256(SCRIPT_DIR / name) for name in SOURCE_FILES}


def engine_fingerprint():
    source = json.dumps(engine_sources(), sort_keys=True, separators=(',', ':'))
    return hashlib.sha256(source.encode()).hexdigest()


def _integer(value, name, minimum=None, maximum=None):
    if isinstance(value, bool) or not isinstance(value, int):
        raise ValueError(f'{name} must be an integer')
    if minimum is not None and value < minimum:
        raise ValueError(f'{name} must be at least {minimum}')
    if maximum is not None and value > maximum:
        raise ValueError(f'{name} must be at most {maximum}')
    return value


def _unit(value, name, maximum=1.0):
    if isinstance(value, bool) or not isinstance(value, (int, float)):
        raise ValueError(f'{name} must be a finite number from 0 to {maximum}')
    if not math.isfinite(value) or not 0 <= value <= maximum:
        raise ValueError(f'{name} must be a finite number from 0 to {maximum}')
    return value


def _machine(value):
    return _unit(value, 'machine', 100)


def _layers(value):
    if value is None:
        return [127]
    if not isinstance(value, (tuple, list)) or not 1 <= len(value) <= 6:
        raise ValueError('velocity_layers must contain 1 to 6 MIDI strengths, including 127')
    result = [_integer(v, 'velocity layer', 1, 127) for v in value]
    if len(set(result)) != len(result) or 127 not in result:
        raise ValueError('velocity_layers must be distinct and include 127 for the fixed preview')
    return sorted(result)


def _validate_voice(genre, instrument, seed, variation, seconds, machine,
                    velocity, hit_index, strike_position, hardness, processing):
    if genre not in GENRES:
        raise ValueError(f'Unsupported genre {genre!r}')
    if instrument not in INSTRUMENTS:
        raise ValueError(f'Unsupported instrument {instrument!r}')
    _integer(seed, 'seed')
    _integer(variation, 'variation', 0, 7)
    _integer(hit_index, 'hit_index', 0, 3)
    _machine(machine)
    for value, name in ((velocity, 'velocity'), (strike_position, 'strike_position'), (hardness, 'hardness')):
        _unit(value, name)
    if not isinstance(processing, bool):
        raise ValueError('processing must be a boolean')
    dur = DURATIONS[instrument] if seconds is None else seconds
    if isinstance(dur, bool) or not isinstance(dur, (int, float)) or not math.isfinite(dur) or not 0 < dur <= 30:
        raise ValueError('seconds must be finite, positive, and at most 30')
    n = round(SR * dur)
    if n < 3:
        raise ValueError('seconds must allow at least three audio frames')
    return n


def render_float(genre, instrument, seed=0, variation=0, seconds=None, machine=50,
                 *, velocity=1.0, hit_index=0, strike_position=.35, hardness=.5,
                 processing=True, wire_coupling=True):
    """Render finite float audio before family calibration and PCM conversion.

    Velocity changes both excitation timbre and global amplitude. The float API
    is intended for component diagnostics; generate() is the export-safe API.
    """
    n = _validate_voice(genre, instrument, seed, variation, seconds, machine,
                        velocity, hit_index, strike_position, hardness, processing)
    if not isinstance(wire_coupling, bool):
        raise ValueError('wire_coupling must be a boolean')
    if velocity == 0:
        return array('f', [0.0]) * n
    module = metallic if instrument in metallic.SUPPORTED else membranes
    kwargs = {'wire_coupling': wire_coupling} if module is membranes else {}
    raw = module.render(genre, instrument, GENRES[genre], n, seed, variation,
                        machine / 100, velocity, hit_index, strike_position, hardness, **kwargs)
    if len(raw) != n:
        raise ValueError('Voice renderer returned an incorrect frame count')
    amount = GENRES[genre]['dist'] * (.25 + .75 * machine / 100)
    finished = dsp.finish_float(raw, amount, processing)
    velocity_gain = velocity ** 1.25
    return array('f', (x * velocity_gain for x in finished))


@lru_cache(maxsize=32)
def _reference(genre, instrument, seed, variation, machine, strike_position, hardness, processing):
    data = render_float(genre, instrument, seed, variation, machine=machine,
                        strike_position=strike_position, hardness=hardness, processing=processing)
    peak = dsp.reconstructed_peak(data)
    if peak <= 1e-10 or not math.isfinite(peak):
        raise ValueError('The canonical strike is empty or invalid')
    gain = REFERENCE_PEAKS[instrument] * FAMILY_RESERVE / peak
    return data, gain


def generate(genre, instrument, seed=0, variation=0, seconds=None, machine=50,
             *, velocity=1.0, hit_index=0, strike_position=.35, hardness=.5,
             processing=True):
    """Return verified mono 44.1 kHz 16-bit PCM with stable family calibration."""
    _validate_voice(genre, instrument, seed, variation, seconds, machine,
                    velocity, hit_index, strike_position, hardness, processing)
    if velocity == 0:
        n = round(SR * (DURATIONS[instrument] if seconds is None else seconds))
        return b'\x00\x00' * n
    reference, gain = _reference(genre, instrument, seed, variation, machine,
                                 strike_position, hardness, processing)
    if velocity == 1 and hit_index == 0 and seconds is None:
        data = reference
    else:
        data = render_float(genre, instrument, seed, variation, seconds, machine,
                            velocity=velocity, hit_index=hit_index, strike_position=strike_position,
                            hardness=hardness, processing=processing)
    quantize_seed = f'{genre}/{instrument}/{seed}/{variation}/{float(velocity).hex()}/{hit_index}/tpdf-v2'
    pcm = dsp.pcm16(data, gain, quantize_seed)
    metrics = dsp.pcm_metrics(pcm)
    if metrics['reconstructed_peak_dbfs'] > dsp.INTERNAL_CEILING_DB:
        raise ValueError('This strike exceeded the calibrated family headroom. '
                         'Choose a different seed or lower hardness; no clipping or per-layer normalization was applied.')
    return pcm


def write_wav(path, pcm):
    if not isinstance(pcm, (bytes, bytearray)) or len(pcm) % 2:
        raise ValueError('PCM must contain complete 16-bit frames')
    with wave.open(str(path), 'wb') as wav:
        wav.setnchannels(1)
        wav.setsampwidth(2)
        wav.setframerate(SR)
        wav.writeframes(pcm)


def _read_pcm(path, expected_frames=None):
    with wave.open(str(path), 'rb') as wav:
        if (wav.getnchannels(), wav.getsampwidth(), wav.getframerate(), wav.getcomptype()) != (1, 2, SR, 'NONE'):
            raise ValueError(f'Invalid WAV format: {path.name}')
        if expected_frames is not None and wav.getnframes() != expected_frames:
            raise ValueError(f'Invalid WAV duration: {path.name}')
        pcm = wav.readframes(wav.getnframes())
        if len(pcm) != 2 * wav.getnframes():
            raise ValueError(f'Truncated WAV: {path.name}')
        return pcm


def preview(outdir):
    """Unchanged fixed-gain backbeat. Render one circular bar, repeat ten times."""
    outdir = Path(outdir)
    sample_data = {}
    maximum_frames = {'kick': SR, 'snare': SR, 'closed_hat': SR // 4}
    for instrument in ('kick', 'snare', 'closed_hat'):
        raw = _read_pcm(outdir / f'{instrument}_01.wav')
        data = array('h', raw)
        if sys.byteorder != 'little':
            data.byteswap()
        if not 0 < len(data) <= maximum_frames[instrument]:
            raise ValueError(f'Preview sample {instrument} exceeds its overlap limit')
        sample_data[instrument] = data
    bar_frames = SR * PREVIEW_SECONDS // PREVIEW_BARS
    buffer = array('d', [0.0]) * bar_frames
    for instrument, step, gain in PATTERN_EVENTS:
        start = round(step * bar_frames / STEPS_PER_BAR)
        for offset, value in enumerate(sample_data[instrument]):
            buffer[(start + offset) % bar_frames] += value * gain
    if max(map(abs, buffer)) > 32766:
        raise ValueError('Preview exceeded fixed mix headroom')
    pcm = array('h', (round(value) for value in buffer))
    if sys.byteorder != 'little':
        pcm.byteswap()
    bar = pcm.tobytes()
    write_wav(outdir / 'preview_20s.wav', bar * PREVIEW_BARS)
    # Three bars cover internal seams; every rendered bar is bit-identical.
    metrics = dsp.pcm_metrics(bar * 3)
    if metrics['reconstructed_peak_dbfs'] > dsp.INTERNAL_CEILING_DB:
        raise ValueError('Preview exceeded the reconstruction headroom gate')
    return metrics


def _filename(instrument, variation, velocity, hit_index):
    base = f'{instrument}_{variation + 1:02d}'
    return base + ('.wav' if velocity == 127 and hit_index == 0 else f'_v{velocity:03d}_r{hit_index + 1:02d}.wav')


def _identity(genre, instrument, seed, variation):
    module = metallic if instrument in metallic.SUPPORTED else membranes
    return module.describe_identity(genre, instrument, GENRES[genre], seed, variation)


def _diagnostics(outdir, genre, seed, machine, strike_position, hardness):
    """Optional coverage clips, separate from the fixed backbeat contract."""
    files = []
    voices = array('f', [0.0]) * (SR * 24)
    events = []
    for index, instrument in enumerate(INSTRUMENTS):
        data = dsp.decode_pcm(_read_pcm(outdir / f'{instrument}_01.wav'))
        start = index * SR * 2
        for i, value in enumerate(data[:len(voices) - start]):
            voices[start + i] += value * .75
        events.append({'seconds': index * 2, 'instrument': instrument})
    # Last crash intentionally has its final portion tapered into this audition;
    # the complete one-shot is preserved in the kit.
    for i in range(SR // 50):
        voices[-1-i] *= i / (SR // 50)
    pcm = dsp.pcm16(voices, seed='voices-diagnostic')
    name = 'voices_24s.wav'
    write_wav(outdir / name, pcm)
    files.append({'file': name, 'frames': len(pcm)//2, 'sha256': _sha256(outdir/name),
                  'purpose': 'Every voice, in manifest instrument order, at two-second intervals; final crash audition is tapered.',
                  'events': events, **dsp.pcm_metrics(pcm)})
    mix = array('f', [0.0]) * (SR * 12)
    events = []
    for voice_index, instrument in enumerate(('kick', 'snare', 'closed_hat')):
        for j in range(8):
            vel = (32, 64, 96, 127)[j] if j < 4 else 96
            hit = 0 if j < 4 else j - 4
            data = dsp.decode_pcm(generate(genre, instrument, seed, 0, machine=machine,
                         velocity=vel/127, hit_index=hit, strike_position=strike_position, hardness=hardness))
            start = round((voice_index * 4 + j * .5) * SR)
            # Diagnostic per-hit gate avoids overlap confusing dynamics judgment.
            limit = min(len(data), SR // 2, len(mix) - start)
            for i in range(limit):
                gate = min(1.0, (limit - 1 - i) / (SR * .006))
                mix[start + i] += data[i] * .75 * gate
            events.append({'seconds': voice_index * 4 + j * .5, 'instrument': instrument,
                           'velocity': vel, 'round_robin': hit+1})
    pcm = dsp.pcm16(mix, seed='dynamics-diagnostic')
    name = 'dynamics_12s.wav'
    write_wav(outdir / name, pcm)
    files.append({'file': name, 'frames': len(pcm)//2, 'sha256': _sha256(outdir/name),
                  'purpose': 'Each of kick, snare and closed hat: four strengths, then four strikes at velocity 96. Tails gated at 0.5 seconds.',
                  'events': events, **dsp.pcm_metrics(pcm)})
    for item in files:
        if item['reconstructed_peak_dbfs'] > dsp.INTERNAL_CEILING_DB:
            raise ValueError('Diagnostic exceeded reconstruction headroom')
    return files


def kit(genre, outdir, seed, variations, machine=50, *, velocity_layers=None,
        round_robins=1, strike_position=.35, hardness=.5, diagnostics=False):
    """Create a fresh kit, preserving existing files and stable sample prefixes."""
    if genre not in GENRES:
        raise ValueError(f'Unsupported genre {genre!r}')
    _integer(seed, 'seed')
    _integer(variations, 'variations', 1, 8)
    _integer(round_robins, 'round_robins', 1, 4)
    _machine(machine)
    _unit(strike_position, 'strike_position')
    _unit(hardness, 'hardness')
    if not isinstance(diagnostics, bool):
        raise ValueError('diagnostics must be a boolean')
    layers = _layers(velocity_layers)
    if len(INSTRUMENTS) * variations * len(layers) * round_robins > MAX_SAMPLES:
        raise ValueError(f'A kit is limited to {MAX_SAMPLES} samples; reduce variations, layers or repeated strikes')
    outdir = Path(outdir)
    if outdir.is_symlink():
        raise ValueError('Output directory must not be a symbolic link')
    if outdir.exists():
        if not outdir.is_dir() or any(outdir.iterdir()):
            raise ValueError(f'Output directory is not empty: {outdir}. Choose a fresh directory.')
    else:
        outdir.mkdir(parents=True, exist_ok=False)
    source_hashes = engine_sources()
    fingerprint = engine_fingerprint()
    specs = []
    identities = []
    for instrument in INSTRUMENTS:
        for variation in range(variations):
            _, family_gain = _reference(genre, instrument, seed, variation, machine, strike_position, hardness, True)
            identities.append({'instrument': instrument, 'variation': variation + 1,
                               'calibration_gain_db': dsp.db(family_gain),
                               **_identity(genre, instrument, seed, variation)})
            for velocity in layers:
                for hit in range(round_robins):
                    filename = _filename(instrument, variation, velocity, hit)
                    pcm = generate(genre, instrument, seed, variation, machine=machine,
                                   velocity=velocity/127, hit_index=hit,
                                   strike_position=strike_position, hardness=hardness)
                    path = outdir / filename
                    write_wav(path, pcm)
                    specs.append({'instrument': instrument, 'variation': variation + 1,
                                  'velocity': velocity, 'round_robin': hit + 1,
                                  'file': filename, 'frames': len(pcm)//2, 'sha256': _sha256(path),
                                  **dsp.pcm_metrics(pcm)})
    preview_metrics = preview(outdir)
    diagnostic_files = _diagnostics(outdir, genre, seed, machine, strike_position, hardness) if diagnostics else []
    if engine_fingerprint() != fingerprint:
        raise ValueError('Synthesis source changed during rendering; generated work was preserved')
    metadata = {
        'name': f'Rusty {genre} kit', 'version': ENGINE_VERSION, 'release_label': RELEASE_LABEL,
        'engine_version': ENGINE_VERSION, 'engine_sha256': fingerprint, 'engine_sources': source_hashes,
        'genre': genre, 'machine': machine, 'seed': seed,
        'sample_rate': SR, 'bit_depth': 16, 'channels': 1, 'variations': variations,
        'velocity_layers': layers, 'round_robins': round_robins,
        'strike_position': strike_position, 'hardness': hardness,
        'sample_peak': SAMPLE_PEAK,
        'gain_policy': {'name': 'canonical-strike-family-v2', 'family_reserve': FAMILY_RESERVE,
                        'reference_peak_targets': REFERENCE_PEAKS, 'velocity_exponent': 1.25,
                        'independent_layer_normalization': False, 'dither': 'deterministic TPDF, 16-bit',
                        'reconstructed_peak_ceiling_db': dsp.PEAK_CEILING_DB,
                        'internal_estimator_gate_db': dsp.INTERNAL_CEILING_DB,
                        'peak_estimator': dsp.PEAK_ESTIMATOR,
                        'note': 'The named internal estimate is independently checked for release; it is not a certified true-peak meter.'},
        'preview': {
            'file': 'preview_20s.wav', 'bpm': PREVIEW_BPM, 'seconds': PREVIEW_SECONDS,
            'bars': PREVIEW_BARS, 'frames': SR * PREVIEW_SECONDS,
            'time_signature': [4, 4], 'steps_per_bar': STEPS_PER_BAR,
            'sample_variation': 1, 'velocity': 127, 'round_robin': 1,
            'pattern_id': PATTERN_ID, 'tail_mode': 'circular',
            'events': [{'instrument': instrument, 'step': step, 'gain': gain}
                       for instrument, step, gain in PATTERN_EVENTS],
            'sha256': _sha256(outdir / 'preview_20s.wav'), **preview_metrics,
        },
        'diagnostics': diagnostic_files, 'instrument_identities': identities,
        'license': 'CC0-1.0 for generated output', 'samples': specs,
        'note': 'Original procedural audio. Acoustic-inspired models; no recorded drum samples. Alpha.v2 listening preference is unvalidated.',
    }
    (outdir / 'kit.json').write_text(json.dumps(metadata, indent=2) + '\n', encoding='utf-8')
    validate_kit(outdir)
    return metadata


def validate_kit(outdir):
    """Check explicit inventory, current engine provenance, formats and digests."""
    outdir = Path(outdir)
    manifest_path = outdir / 'kit.json'
    if outdir.is_symlink() or manifest_path.is_symlink() or not manifest_path.is_file():
        raise ValueError('Kit and manifest must be regular local paths')
    if manifest_path.stat().st_size > 4_000_000:
        raise ValueError('Manifest is unexpectedly large')
    metadata = json.loads(manifest_path.read_text(encoding='utf-8'))
    if not isinstance(metadata, dict):
        raise ValueError('Manifest must be an object')
    if not isinstance(metadata.get('genre'), str) or metadata['genre'] not in GENRES:
        raise ValueError('Unsupported manifest genre')
    _integer(metadata.get('seed'), 'manifest seed')
    _machine(metadata.get('machine'))
    _unit(metadata.get('strike_position'), 'manifest strike_position')
    _unit(metadata.get('hardness'), 'manifest hardness')
    if metadata.get('version') != ENGINE_VERSION or metadata.get('release_label') != RELEASE_LABEL:
        raise ValueError('Manifest release declarations do not match')
    expected_policy = {
        'name': 'canonical-strike-family-v2', 'family_reserve': FAMILY_RESERVE,
        'reference_peak_targets': REFERENCE_PEAKS, 'velocity_exponent': 1.25,
        'independent_layer_normalization': False, 'dither': 'deterministic TPDF, 16-bit',
        'reconstructed_peak_ceiling_db': dsp.PEAK_CEILING_DB,
        'internal_estimator_gate_db': dsp.INTERNAL_CEILING_DB, 'peak_estimator': dsp.PEAK_ESTIMATOR,
    }
    policy = metadata.get('gain_policy', {})
    if not isinstance(policy, dict) or any(policy.get(k) != v for k,v in expected_policy.items()):
        raise ValueError('Manifest gain/measurement policy does not match')
    if policy.get('independent_layer_normalization') is not False:
        raise ValueError('Velocity layers cannot declare independent normalization')
    if metadata.get('engine_version') != ENGINE_VERSION or metadata.get('engine_sha256') != engine_fingerprint():
        raise ValueError('Kit engine provenance does not match the current engine')
    if metadata.get('engine_sources') != engine_sources():
        raise ValueError('Kit source-file digests do not match')
    for key, expected_value in (('sample_rate', SR), ('bit_depth', 16), ('channels', 1)):
        if type(metadata.get(key)) is not int or metadata[key] != expected_value:
            raise ValueError('Kit format declarations are invalid')
    variations = _integer(metadata['variations'], 'variations', 1, 8)
    rounds = _integer(metadata['round_robins'], 'round_robins', 1, 4)
    layers = _layers(metadata['velocity_layers'])
    expected = {_filename(instrument, variation, velocity, hit)
                for instrument in INSTRUMENTS for variation in range(variations)
                for velocity in layers for hit in range(rounds)}
    if len(expected) > MAX_SAMPLES or len(metadata['samples']) != len(expected):
        raise ValueError('Incorrect sample inventory')
    entries = {}
    for sample in metadata['samples']:
        instrument = sample['instrument']
        if instrument not in INSTRUMENTS:
            raise ValueError('Unsupported manifest voice')
        var = _integer(sample['variation'], 'sample variation', 1, variations)
        vel = _integer(sample['velocity'], 'sample velocity', 1, 127)
        hit = _integer(sample['round_robin'], 'sample round robin', 1, rounds)
        name = _filename(instrument, var-1, vel, hit-1)
        if name != sample['file'] or name in entries or name not in expected:
            raise ValueError('Invalid or duplicate sample filename')
        if sample['frames'] != round(SR * DURATIONS[instrument]):
            raise ValueError('Invalid sample frame declaration')
        entries[name] = sample
    if set(entries) != expected:
        raise ValueError('Manifest sample inventory mismatch')
    standard = metadata['preview']
    preview_contract = {
        'file': 'preview_20s.wav', 'bpm': PREVIEW_BPM, 'seconds': PREVIEW_SECONDS,
        'bars': PREVIEW_BARS, 'frames': SR * PREVIEW_SECONDS, 'time_signature': [4, 4],
        'steps_per_bar': STEPS_PER_BAR, 'sample_variation': 1, 'velocity': 127,
        'round_robin': 1, 'pattern_id': PATTERN_ID, 'tail_mode': 'circular',
    }
    if not isinstance(standard, dict):
        raise ValueError('Preview declaration must be an object')
    for key, expected_value in preview_contract.items():
        if type(standard.get(key)) is not type(expected_value) or standard[key] != expected_value:
            raise ValueError(f'Fixed preview declaration mismatch: {key}')
    if not isinstance(standard.get('events'), list) or any(
            not isinstance(event, dict) or type(event.get('step')) is not int for event in standard['events']):
        raise ValueError('Invalid preview event declaration')
    expected_events = [{'instrument': i, 'step': s, 'gain': g} for i,s,g in PATTERN_EVENTS]
    if (standard['file'] != 'preview_20s.wav' or standard['frames'] != SR*20
            or standard['events'] != expected_events or standard['pattern_id'] != PATTERN_ID):
        raise ValueError('Fixed preview contract mismatch')
    entries['preview_20s.wav'] = standard
    diagnostics = metadata.get('diagnostics', [])
    for item in diagnostics:
        name = item['file']
        if name not in DIAGNOSTIC_FILES or name in entries:
            raise ValueError('Invalid diagnostic filename')
        expected_frames = SR * (24 if name == 'voices_24s.wav' else 12)
        if item['frames'] != expected_frames:
            raise ValueError('Invalid diagnostic duration')
        entries[name] = item
    for name, item in entries.items():
        path = outdir / name
        if path.is_symlink() or not path.is_file() or _sha256(path) != item['sha256']:
            raise ValueError(f'Export checksum or file-type mismatch: {name}')
        _read_pcm(path, item['frames'])
    return metadata


def export_zip(outdir, metadata):
    """Archive only explicit verified manifest members; never overwrite a ZIP."""
    outdir = Path(outdir)
    if validate_kit(outdir) != metadata:
        raise ValueError('The supplied metadata differs from kit.json')
    files = ['kit.json', metadata['preview']['file']]
    files += [sample['file'] for sample in metadata['samples']]
    files += [item['file'] for item in metadata.get('diagnostics', [])]
    zip_path = outdir.parent / (outdir.name + '.zip')
    with zip_path.open('xb') as destination:
        with zipfile.ZipFile(destination, 'w', compression=zipfile.ZIP_DEFLATED, compresslevel=6) as archive:
            for filename in sorted(files):
                info = zipfile.ZipInfo(filename, date_time=(1980,1,1,0,0,0))
                info.create_system = 3
                info.external_attr = 0o100644 << 16
                info.compress_type = zipfile.ZIP_DEFLATED
                archive.writestr(info, (outdir/filename).read_bytes(), compresslevel=6)
    with zipfile.ZipFile(zip_path) as archive:
        if archive.testzip() is not None or set(archive.namelist()) != set(files):
            raise ValueError('Written ZIP failed integrity verification')
    return zip_path


def main():
    parser = argparse.ArgumentParser(description='Rusty alpha.v2 original procedural drum kits.')
    parser.add_argument('--genre', choices=GENRES, required=True)
    parser.add_argument('--output', type=Path, default=Path('output-kit'))
    parser.add_argument('--seed', type=int, default=42)
    parser.add_argument('--variations', type=int, default=2)
    parser.add_argument('--machine', type=int, choices=range(101), default=50)
    parser.add_argument('--velocity-layers', default='127', help='Comma-separated MIDI strengths, including 127')
    parser.add_argument('--round-robins', type=int, default=1)
    parser.add_argument('--strike-position', type=float, default=.35)
    parser.add_argument('--hardness', type=float, default=.5)
    parser.add_argument('--diagnostics', action='store_true')
    parser.add_argument('--zip', action='store_true')
    args = parser.parse_args()
    try:
        if args.zip and args.output.parent.joinpath(args.output.name+'.zip').exists():
            raise ValueError('The destination ZIP already exists. Choose a fresh output directory.')
        layers = [int(x) for x in args.velocity_layers.split(',')]
        metadata = kit(args.genre, args.output, args.seed, args.variations, args.machine,
                       velocity_layers=layers, round_robins=args.round_robins,
                       strike_position=args.strike_position, hardness=args.hardness,
                       diagnostics=args.diagnostics)
        if args.zip:
            print(export_zip(args.output, metadata))
    except (ValueError, OSError) as error:
        parser.error(str(error))
    print(json.dumps({'genre': args.genre, 'machine': args.machine, 'samples': len(metadata['samples']),
                      'output': str(args.output), 'engine_version': ENGINE_VERSION,
                      'release_label': RELEASE_LABEL, 'engine_sha256': metadata['engine_sha256']}))


if __name__ == '__main__':
    main()

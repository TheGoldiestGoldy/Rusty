# Factory previews

Rusty can export a short Ogg Vorbis demo for every accepted recorded
instrument, drum kit, one-shot, loop and built-in preset. The Library looks
them up by stable id in `<content root>/previews/manifest.json` and plays them
through the existing audition stream. Previews never enter the project graph,
undo history or project file.

Installed instruments that are not accepted recorded-catalogue patches
(`needs_review`, `rejected`, or not in the catalogue) are excluded explicitly
with an `EXCLUDED <id> (<reason>)` line: the renderer never attempts them,
never writes silent or invented audio for them, and removes any stale manifest
entry/Ogg left by an older run. Excluded instruments are not a render failure.
Exclusion-only packs are still checked and pruned; a corrupt existing manifest
fails instead of being overwritten. Stale cleanup only removes regular `.ogg`
files that resolve inside the real `previews/` directory, protects retained
manifest references and reserved files, and exits nonzero if cleanup fails.

`--set accepted` is an exact package contract over all accepted instruments
plus installed kits, plus only the stale exclusions selected for the current
operation (after `--pack` navigation). Rendering into a destination whose
existing manifest contains unrelated native/one-shot/loop/uncatalogued items
or out-of-navigation excluded records is refused; `--check` reports them as
`UNEXPECTED` and fails. Exact operations validate the unsanitized manifest
(malformed/duplicate records are refused rather than silently dropped) and
report unreferenced physical `.ogg` files as `UNEXPECTED FILE`/refusal rather
than deleting files of uncertain ownership. Ordinary selections stay
incremental and tolerate unrelated manifest entries.

Before any write, the destination is validated: `previews/` and pack
subdirectories must be real directories (symlink redirection is refused with
`unsafe preview destination`), and existing targets must not be symlinks.
Existing selected destinations must be owned by that candidate's manifest
record; an unowned pre-existing file is refused rather than overwritten.
Manifest replacement uses an exclusively created fresh temporary file; any
pre-existing legacy `manifest.json.tmp` entry is refused without being opened.
Stale cleanup binds each old record to independently known installed
pack/kind/source identity and removes only a regular `.ogg` whose path exactly
matches `preview_rel_path` for that record's kind/pack/name and full 64-hex
fingerprint; unrecognised or inconsistent legacy records are refused/preserved.
In an exact accepted package, a preserved legacy file that would remain
unreferenced is refused instead of reporting success.

Rendering writes new previews into an exclusively owned, transaction-specific
directory (`<content root>/.rusty-preview-txn-<id>`) described by a versioned
durable journal (`<content root>/.rusty-preview-transaction.json`). The journal
records the transaction identity, old manifest identity, prospective manifest
digest/temporary file, independently validated generated/previous records,
every staged/backup artifact with its exact byte length and SHA-256, created
directories and pending removals. Preview files are copied into a fresh
temporary file in the destination directory and atomically renamed, so staging
can be on another filesystem and a previously published path stays available
until replacement; old paths are removed only after publication succeeds.

The immutable v3 package journal is limited to 4 MiB before acquisition.
The writer keeps its own synced ownership log under
`$XDG_CACHE_HOME/rusty/preview-transactions/` (default `~/.cache/rusty/preview-transactions/`),
keyed by content-root path, device and inode. It binds the journal digest and
nonce to the staging directory and the inodes used for installation and
manifest publication. Keep the root and this private cache together until
cleanup finishes. A missing, redirected, shared or incomplete ownership log
blocks automatic recovery. Do not copy a log from another root or include it
in a distributed package.

Only the writer log advances the phase. Preparation syncs the staged files,
backups, previous manifest snapshot and staging directory before installation.
Before renaming the manifest the writer records uncertain publication. If the
rename fails it can restore the old files. If the rename succeeds but the
directory sync fails, the writer stops with the evidence intact. On retry it
verifies the published inode and contents and syncs the directory before
committing and removing old files. Rollback retries sync the affected
directories even when an earlier restoration is already visible.

Authorized renders hold an exclusive flock on the content-root directory
descriptor across recovery, staging, installation, validation, publication and
cleanup. `--check` takes a nonblocking shared lock and reports a busy active
writer; `--check`, `--dry-run` and refused renders never recover, create
directories, create lock files or delete transaction artifacts. They report
pending journals and unexpected `.rusty-preview-txn-*` entries without
repairing or sweeping them by prefix. Legacy or unverifiable journals are
preserved for manual resolution.

Recovery preflights the projected package inventory and selected destinations
alongside the entire journal, exact artifact membership, manifest
replacement identity, parent/leaf containment and every target/pending-removal
state through descriptor-relative no-follow operations before any mutation.
Already-restored targets are idempotent, backups are copied rather than
consumed, and rollback or committed cleanup keeps its journal/backups until
every step and directory sync succeeds, so interruption or a partial restore
can be retried safely. Changed targets, forged records, foreign backups,
redirected parents and retained-file removals fail closed without touching any
file. Equal old/new manifest bytes are classified by the manifest file's
replacement identity, not bytes alone; journal acquisition failure never
triggers rollback or removes another writer's artifacts. Empty destination
directories may remain after rollback. An unexpected install or restore
temporary, even with matching bytes, blocks recovery for manual inspection.
An interrupted copy without a live ownership guard is preserved.

Run the failure and lock regressions with `cargo test -p daw-engine --features
test-gates --bin render-previews --test preview_cli` in debug and with
`--release`. Production builds omit the environment-controlled gates.

## Generate

From the repository, with the installed content as the default root:

`rusty_content.py build` generates previews for installed packs and native
presets after updating the registry. It uses `RUSTY_PREVIEW_RENDERER` or a
`render-previews` executable on PATH, otherwise builds the renderer with Cargo.
Rendering errors fail the content build. Packaging must include the resulting
`previews` directory alongside the content packs.

```bash
# Small representative batch (9 items; about 0.5 MB and 20 s on this PC)
cargo run -p daw-engine --bin render-previews -- --set fixtures

# Every built-in PNO-1/EPN-1/SYN-1/FM-1 preset and synthesized drum kit
cargo run -p daw-engine --bin render-previews -- --set native

# One factory pack at a time
cargo run -p daw-engine --bin render-previews -- --set factory --pack ganjo

# Accepted instrument/kit packaging scope (no one-shots, loops or presets)
cargo run -p daw-engine --bin render-previews -- --set accepted --yes

# Verify that every selected item still matches its manifest fingerprint
cargo run -p daw-engine --bin render-previews -- --set fixtures --check

# Use a test root instead of the user's installed content
cargo run -p daw-engine --bin render-previews -- --root /tmp/rusty-content --set fixtures
```

A full `--set factory`, `--set accepted` or `--set all` without `--pack` or
`--limit` is refused unless `--yes` is supplied. That is deliberate: the
installed library is about 15 GB, while all previews together are roughly
100 MB. `--check` and `--dry-run` write nothing and do not require `--yes`; they
report pending transactions or an active writer instead of recovering them.

## What is rendered

| Role | Phrase | Duration |
| --- | --- | --- |
| lead / FX / unknown instruments | original A-minor melody | 4.8 s |
| keys / pads / pianos / strings | original Am–F–C–G chords | 4.8 s |
| bass | original bass line over the same progression | 4.8 s |
| drum kit / drum rack | original 100 BPM beat with a closing fill | 4.8 s |
| one-shot | the sample itself, peak-normalized | natural, at most 12 s |
| loop | the loop itself, faded | natural, at most two bars (4.8 s at 100 BPM) |

The four phrase files are in `tools/content/demo-phrases/` and are original
Rusty material (GPL-3.0-or-later), not a transcription. Musical previews use
the real `daw_engine::render_offline` path, the real native instrument, SFZ
multisample loader or drum-rack engine. There is no fake waveform or silence
presented as an instrument.

## Encoding and level

- Ogg Vorbis, average bitrate 96 kbps, stereo, 48 kHz, encoded by the
  BSD-3-Clause pure-Rust `vorbis-enc` crate. Symphonia already decodes Ogg
  Vorbis.
- Non-silent previews are normalized to approximately −6 dBFS before
  encoding. Codec overshoot measured on the fixture set is −5.5 to −6.8 dBFS.
  Unusable or silent renders fail the build. Retained/checked previews are
  verified strictly against the manifest record: exact byte size, complete Ogg
  page sequence with CRCs and an end-of-stream page, Vorbis identification,
  48 kHz stereo, duration within 0.05 s, strict per-packet decoding, finite
  samples and non-silence. Completely invalid or decodable-but-short,
  corrupted or truncated Ogg files are regenerated or refused rather than
  accepted solely because they decode to some non-silent audio.
  The manifest retains the `silent` field for reading legacy installs.
- SFZ previews use loaded zones in the default articulation. The renderer
  keeps the original register when possible, shifts the phrase by octaves
  for other registers, and uses nearby mapped keys and velocities for
  narrower instruments. Unplayable chord tones can collapse to one key.
- Short fades prevent clicks. One-shots and loops use their natural duration;
  musical demos use the full two bars (4.8 s at 100 BPM) rather than truncating
  the last chord or fill to fit 4 s.
- The encoder uses a fixed stream serial. For the same PCM and encoder version
  the generated file is byte-identical; `--force` on the fixture set produced
  the same SHA-256 for every file.

## Manifest

`previews/manifest.json` contains only paths relative to the content root:

| Field | Meaning |
| --- | --- |
| `id` | stable id: `native:<bank>:<preset>`, `<pack>:instrument:<sfz>`, `<pack>:kit:<name>`, or the content asset id |
| `name` | Library display name |
| `role` | `lead`, `keys`, `bass`, `kit`, `one-shot` or `loop` |
| `kind` | `native-preset`, `instrument`, `kit`, `one-shot` or `loop` |
| `pack` / `source` | pack id and source path or preset name; no user path |
| `path` | `previews/...ogg`, validated as relative and contained |
| `duration_s`, `peak_dbfs`, `silent` | measured after render |
| `fingerprint` | SHA-256 of content hashes, preset values, phrase data and version, renderer version and codec id |
| `pcm_sha256` | hash of the normalized PCM before encoding |
| `bytes` | file size |

Inputs that can change a preview are hashed: content pack version, SFZ file
bytes and zone hashes, kit pad paths and hashes, asset SHA-256/processing, or
native preset values. If an input changes, the old manifest entry is invalid,
the renderer writes and validates the new fingerprinted file before publishing
the new manifest; old paths are removed only after publication succeeds. Exact
accepted rendering aborts before publication and rolls back on any candidate
failure, and validates retained/skipped members with the strict size, codec,
duration and stream-completeness verifier so same-length, short or truncated
damage is regenerated or refused. If a same-path replacement or manifest
replacement fails or is interrupted, backups and the durable transaction
journal restore the previous package; failed rollback or post-publication
cleanup retains its evidence for an idempotent retry.

Exact accepted checking requires every record path to equal its independently
identified generated `preview_rel_path`, every referenced member to be a
regular non-symlink file inside the real `previews/` directory, and every
physical preview inode to be used by one record only.

Each preview is installed through a fresh temporary file in the target
directory and an atomic rename. The manifest is written to an exclusively
created fresh temporary file, synced and renamed, with the previews directory
synced before the transaction is treated as committed. Pre-existing temporary
hard links or symlinks are never opened or truncated. A crash cannot expose a
partial Ogg or a half-written manifest. Automatic restart requires a
verifiable journal, writer log and phase-appropriate physical evidence.

## Storage

Measured fixture batch: 9 files, 503 KB total, 0.5 MB folder. Measured
individual durations: eight 4.8 s musical previews, one 2.8 s one-shot and one
4.0 s loop.

The historical 2 December 2026 full-catalog run used the older 15-pack
installed set (284 multisampled instruments, 16 kits, 925 unique one-shots and
54 loops; 1,381 previews in 50.0 MB). It is not the current 37-pack catalogue.
The current accepted instrument/kit scope (290 candidate recorded instruments
+ 16 installed kits) was rendered as 306 previews in 19,159,666 bytes
(19.4 MB folder) in an isolated accepted-scope package run; the full current
`--set all`/factory content build (including one-shots, loops and native
presets) has not been run for this catalogue revision. Output varies with
installed content and is generated data, not committed to Git.

## Roles and unknown content

Role priority:

1. explicit `preview_role` on the instrument, kit or asset metadata;
2. family rule: bass → bass, drums/percussion/mallets → kit,
   piano/keys/organ/pad/string/choir/vocal → keys, everything else → lead;
3. asset kind: one-shot → one-shot, loop → loop; multisample zone → no
   separate preview.

Unknown or ambiguous families get the melody, never an invented instrument
category. Drum phrase names (`kick`, `snare`, `closed hat`, toms, `crash`) are
mapped to each kit's actual pad roles; only standard names fall back to General
MIDI notes.

## Library player

Single-clicking a Factory row selects it and starts its preview. The small
player below the factory credits/detail panel has PLAY/STOP, LOOP, a thin
progress bar, the item name and the shared preview volume. Escape stops it
unless a text field has keyboard focus. Dragging a row still inserts it; a
drag does not start a preview. Built-in presets use the same manifest and
start their preview on a single click; dragging still loads the device.

When a generated preview is absent, one-shots and loops play their raw file,
accepted recorded instruments play one mapped raw zone sample nearest middle C,
and drum kits play one real pad sample. Rejected or uncatalogued instruments
never get generated or raw audio: instrument acceptance is checked before both
sources, the prior audition is stopped/forgotten, and the status explains that
the patch is not accepted. A ready generated preview is played immediately
without reading or parsing the SFZ; raw mapping resolution runs on a single
cancellable worker with latest-request-wins stale protection. Raw mapping and
kit pad paths are resolved against the canonical content-pack boundary,
including includes, and validated audio results are delivered as canonical
paths without UI-side re-probing. When raw audio or a missing-source result
arrives, a now-ready generated preview for the same item takes precedence.
A missing raw path is never retried as audio if it appears before delivery.
Raw mapping/include readers use one
pack-bound nonblocking regular-file opener, verify the actually opened
descriptor resolves inside the canonical content pack before consuming bytes,
enforce per-file and cumulative read budgets and cancellation checkpoints, and
propagate include errors immediately. SFZ expansion is a bounded, cancellable
parser: cumulative input (16 MiB), definitions, tokens, substitution
intermediates (checked before allocation), expansion/output (8 MiB), includes
(2,048), attempted regions (10,240), inherited/opcode work and sample-path bytes
(4 MiB) all have limits. Invalid ranges are checked before joining paths;
their diagnostics use bounded prefixes and a separate 1 MiB budget.
These limits and descriptor checks mean a named pipe, substitution amplification or
oversized includes cannot monopolize the sole fallback worker. WAV variants
rejected by the Symphonia parser but known in the installed catalogue (such as
VCSL's 20-byte PCM `fmt ` chunk) are decoded by the same bounded, cancellable
preview path; both decoder attempts use the same opened file descriptor, so
pathname replacement between attempts cannot redirect audio. The fallback
rejects premature EOF of declared audio data and partial frames while
reading only the input frames required for the 60-second prefix, validates supported
channel counts/sample formats before allocating, uses the shared resampler
workspace guard, and checks cancellation during streaming conversion. Raw
instrument, kit, one-shot and loop sources retain their canonical pack boundary.
The decode worker opens nonblocking and verifies the regular file descriptor
remains inside that boundary for
initial playback and replay. Every factory audition path (generated preview,
native preset, instrument/kit raw fallback and ordinary raw one-shot/loop)
starts in a loading state, promotes to playing only after successful worker
completion, and reports terminal decode or output-stream failures in
`Studio.status` while retaining generated-preview diagnostics; superseding a
request clears obsolete completion state. Stream failures carry the stream
generation; an old callback cannot cancel a pending raw mapping. A source
worker startup failure is reported immediately. Unreadable or missing mappings
report source errors rather than becoming decoder input. A manifest whose Ogg
is missing reports a broken preview install (`preview file missing`), a
missing raw fallback reports the missing source file, and an unreadable
existing manifest stays reported (also when raw fallback still plays) and is
combined with later raw mapping failures instead of being lost. A missing
manifest with no fallback keeps the honest "no preview yet" state.

The player has its own small output stream. It does not mutate the project,
push undo, recompile the project graph or feed the master/export path.

## Not done

- Previews are generated locally; packaging them with the core content set is
  a separate packaging task. The accepted instrument/kit scope can be rendered
  with `--set accepted --yes` into a private test root for handoff to 500.
- Broad current-catalogue rendering has not been run. Only the 9-item fixture
  batch, two native drum-kit previews, and the isolated accepted-scope
  instrument/kit package run (306 previews) were rendered and measured on this
  PC; the older 1,381-item historical run is described under Storage.
- No human listening test was performed under Xvfb; the owner must judge the
  musical result.
- The 89 non-accepted instrument rows (58 needs_review, 31 rejected at this
  catalogue revision) are intentionally excluded from generated previews and
  keep explicit missing-preview states under ALL/INSTRUMENTS; their catalogue
  statuses and fixed-phrase policy are unchanged.

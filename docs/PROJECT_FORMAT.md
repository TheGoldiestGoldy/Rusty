# Project serialization and interchange

## Current project persistence

The egui app uses `serde_json` to save `daw_core::model::Project` as human-readable JSON. Since 30 November 2026 every file carries a top-level `schema_version` and loads through a migration chain. The authoritative list of saved keys is `crates/daw-core/tests/fixtures/projects/schema-v21-keys.txt`.

```text
Project
  schema_version
  name
  tempo_map
  time_signature
  global_scale? (root and mode)
  master (volume, native effects[], automation[])
  tracks[]
    id, name, kind, volume, pan, muted, solo, color?
    sends[] (return_id, level, pre_fader)
    instrument? (bank, preset, native uid and payload)
    effects[] (kind, uid, enabled, values, utility? {gain_db, pan, width, mono, bass_mono_hz, phase, swap, dc_filter})
    automation[]
    clips[]
      id, start (ticks), duration (ticks), scale_override?
      kind: Audio { source: PathBuf, warped: bool }
         or Midi { notes[]: pitch, start, duration, velocity, muted }
      session_capture? (recorded Session performance clips only; see Version 14 → 15)
  session_mixes[]? (brief 440: clips[] ids, events[] {tick, offset_ns, action})
```

**Caveats:** Audio files stay linked by path; bytes are not embedded in the `.rusty` JSON. A project is portable after **File → Collect All and Save**, which copies referenced files into its `media/` folder and records their identity in `manifest.json` beside the project. The `warped` model flag does **not** mean there is an implemented warp renderer. Do not hand-edit arbitrary files unless you validate expected fields. Older project files relied on serde defaults for `muted` and `solo`.

## Schema versions and migrations

- `schema_version` is a whole number at the top of the document. Files written before 30 November 2026 have none and are **version 0**. This build writes **version 21** (`daw_core::CURRENT_SCHEMA_VERSION`).
- Loading (`daw_core::load_project_bytes`): a current file deserializes directly. Any other file is parsed to a JSON tree, run through `migrate(value, from)` one step at a time (`v0_to_v1`, `v1_to_v2`, ...), then deserialized. Version 0 → 1 changes no shape; it makes two old fix-ups explicit: a blank `record_input`/`record_input_id` means automatic input, and a missing `name` becomes "Untitled".
- Additive fields that do not bump the version (2 December 2026, launch 09): `AudioClip.reversed`, `pitch_semitones`, `fine_cents` and `DrumPad.region` (`start_frame`, `end_frame`, `rate`). All are `#[serde(default)]` and omitted at their defaults, so older files load unchanged and untouched clips save as before. An older Rusty that opens a file using them ignores the fields and plays the clip forward at its original pitch.
- Launch 13 adds optional `Track.frozen` at the current schema version. Its `path` identifies the hidden Arrangement render, typically in the saved project's `media` folder, and `frames` records the rendered length. Original clips and devices remain in the project for Unfreeze. The field is omitted for ordinary tracks, and older project files load with every track unfrozen.
- Launch 270 adds optional `Track.color` (one of the five existing timeline tokens) and optional `BuiltinEffect.utility` (UTILITY gain, pan, width, mono, bass-mono cutoff, phase, swap and DC filter) at version 11. Both are `#[serde(default)]` and omitted at their defaults, so old projects load unchanged and untouched effects write no `utility` block. Older Rusty builds ignore the unknown `color`/`utility` fields, but a project that actually contains a `BuiltinEffectKind::Utility` insert cannot be deserialized by a pre-270 build; that is the only pre-270 incompatibility and it does not change the version number.
- Version 2 → 3 (launch 06): adds an empty unity-gain `master` channel; tracks default to no sends and there are no Return tracks.
- Version 3 → 4 (launch 02B): every plug-in insert on every track (Audio, MIDI, Group and Return alike) gets a `uid` (`legacy_insert_uid(track id, place)` for migrated inserts; new ones get a fresh id), and automation lanes may target `{"PluginParam": {"insert_uid": …, "param_id": …}}` with normalized 0..1 points. Returns, sends and the master channel from version 3 are kept unchanged. A version 2 file runs both steps. Older Rusty builds open a version 4 file read-only.
- Version 4 → 5 (launch 07A): native instruments get a persistent nonzero `uid`. Migration assigns missing IDs deterministically while reserving existing native device IDs. Colliding native IDs are retired rather than choosing an arbitrary destination for a lane. Volume, Pan and PluginParam lanes keep their existing meaning. The new saved targets are `DeviceParam` (owning track's effect/instrument), `Send` (owning track to `return_id`), and `MasterVolume` / `MasterDevice` (stored in `master.automation`). Device parameters are normalized 0..1. Saves retain the optional `tempo_map.ramp_starts` and `meter_changes` fields written by brief 11 builds. Ramp playback, meter-aware Arrangement behavior and tempo automation are part of the brief 11 integration.
- Version 5 → 6 (launch 12 PR A) adds `count_in_bars` (0, 1, 2 or 4) and the optional `punch_range`. A punch range has start and end ticks and an enabled flag. Older documents default to count-in off and no punch range. Both defaults are omitted from saves.
- Version 6 → 7 (launch 150) adds optional `Track.device_chain`. Its `instrument` identifies an external MIDI instrument by plug-in UID. Its `effects` list contains ordered `{"builtin": UID}` and `{"plugin": UID}` references to the track's existing devices. Absence preserves built-ins before external effects, with the first live MIDI insert as the instrument. An explicit chain treats its external inserts as effects unless it identifies a valid instrument. Stale and duplicate references are ignored, and unlisted effects append in their original order.
- Version 7 → 8 (launch 160) adds an optional outgoing `segment` to an automation point. An omitted segment is linear. `"hold"` holds the left value up to the right point. `{"curve": {"bend": 0.5}}` applies a bend in the range [-1, 1], with zero equivalent to linear. Existing device chains retain their order.
- Version 8 → 9 (brief 170) adds optional `Track.midi_effects`, the ordered list of devices before a MIDI instrument. Each entry saves its device kind, enabled state, stable UID and physical parameter values. Older projects have an empty MIDI effect chain, and an empty chain is omitted when saved. RANDOM derives its seed from the existing project name and device UID.
- Version 9 → 10 (brief 210, owner-approved 11 December 2026) adds loop-recorded take lanes. `Track.take_lanes` lists the passes oldest first; each `TakeLane` has a stable `id` (never reused in the project), the pass as an ordinary audio `take` clip with its own WAV, and `partial` when Stop or an input failure cut the pass short. `Track.take_lanes_collapsed` hides them in Arrangement. The comp is ordinary audio clips in `Track.clips` whose `Clip.take_id` names the take they were cut from; adjacent comp segments overlap by up to 5 ms and use the existing `crossfade_in_ms`. A flattened comp is a normal clip with no `take_id`, and the take files stay. The migration only bumps the version: older projects load with no take lanes, and the new keys are omitted when empty.
- Version 10 → 11 (brief 320) adds optional `Project.ab_sides`, the active A/B comparison side per device. Each entry stores the owning track, the device UID (0 for a track instrument) and `a` or `b`. Only the active side is saved; the opposite snapshot stays in the app session. Side A is the default and writes no entry, so projects that never used A/B keep the field omitted. Older projects load with every device on side A.
- Version 11 → 12 (brief 440) adds optional `Clip.envelopes`. Each uses an existing automation lane evaluated relative to the Session clip. An optional positive `loop_ticks` gives the envelope an independent loop. Omitted length follows the clip. Older clips load without envelopes. Empty envelope lists are omitted when saved.
- Version 12 → 13 (brief 380) adds Convolution, Plate/Hall, Spectrum and Tuner device kinds and optional `BuiltinEffect.spatial` settings. Custom convolution WAVs use project-relative paths. Earlier racks load with default spatial settings, and effects at those defaults omit the field when saved.
- Version 13 → 14 (brief 330) adds optional `Track.racks`. Each top-level rack owns an ordered list of branches and eight macros. Branch entries own the existing effect or instrument payloads in signal order. A rack in the audio path appears as `{"rack": UID}` in `Track.device_chain.effects`. A MIDI instrument rack uses `Track.device_chain.instrument_rack` in the instrument position. The migration adds no values to existing projects. An older reader may reject the new effect-order enum. When it can decode the known fields, the project opens read-only under the existing version gate.
- Version 14 → 15 (brief 440) adds recorded Session performance. The migration is a no-op: older files simply have no captured clips and no mixer events. A clip recorded from the Session view into the Arrangement carries an optional `session_capture` with `cue` (`Initial`, `OpeningTail`, `Launch`, `Follow`, `Repeat`), `follow_stop`, `loop_ticks`, `phase_ticks`, `launch_age_ticks`, `start_offset_ns` and `end_offset_ns` (sub-tick offsets, each within ±1 s), `source_clip` (the Session clip it came from) and `opening_audio` (the playing audio state when the take began mid-clip: sample rate, position, frames to wrap, loop length, voice gain, track gate and whether it was fading out). Clip content is stored in the recorded Arrangement clip itself, so the Session slot can change later. Optional `session_mixes` stores the sample-aligned mixer moves for each take as `clips` (the captured clip ids it belongs to) and `events`, capped at 131,072 events across the project. On load, a mix whose captured clips are all gone, or that has no events, is pruned. Loading refuses a captured clip with a negative start, no length, a take lane or out-of-range timing, and the error names the clip and track.
- Version 15 → 16 (slice 4 of brief 240) adds an optional `warp` block on an Audio clip: `mode` (`Off`, `Repitch`, `Tonal`, `Texture`), `follow_tempo`, `source_bpm`, `stretch_ratio`, `pitch_semitones`, `fine_cents`, `formant_preserve` and `engine_rev` (introduced at revision 1). The migration is an identity. The block is omitted when absent, so ordinary clips keep the varispeed path. `Off` and `Repitch` clips keep varispeed (`pitch_semitones`/`fine_cents` on the clip) and do not read the block. The clip's own `pitch_semitones` and `fine_cents` keep their meaning. Warp pitch lives inside the block. Saved timeline length does not change; the stretch ratio only changes how much source is consumed. An older build opens a v16 file read-only, because its file_version is above what it writes, and it plays the clip unstretched. Only Save As from that build drops the `warp` block. `Texture` uses the same voice with a tonality limit (1500 Hz, an untuned starting value): content above the limit is not pitch-shifted. `Tonal` uses no limit.
- Version 16 → 17 (slice 5 of brief 240) adds optional `warp.map`, with a reference sample rate and ordered absolute source-frame / clip-local tick anchors. The map validator checks that the first and last anchors match the source trim and clip duration and that both axes increase strictly. For a mapped clip, its saved source trim offset uses the map reference rate. Both ordinary project I/O and background saves validate map geometry before publication. The identity migration keeps legacy clips map-free. A v17 project read by v16 opens read-only.
- Version 17 → 18 (slice 7 of brief 240) adds the `Beats` value for `warp.mode`. Beats does not use the stretcher: on graph build it detects the transients in the clip's source window, cuts slices there and plays each slice at its original speed and pitch from the timeline position the warp gives it (`stretch_ratio`, `follow_tempo` with `source_bpm`, or `warp.map`). A slice cut short fades out over 5 ms under the next one; a slice with time to spare loops its tail and fades to silence before the next. At ratio 1 the clip renders exactly as unwarped. Warp pitch is ignored in Beats. Beats renders on resident Arrangement sources; streamed and Session clips show it as unavailable and play unwarped. The migration is an identity, and the legacy `warped` flag is not converted to `Beats`. A v17 build opens a v18 project read-only, but refuses one that contains a Beats clip because it does not know the mode.
- Warp engine revision 2 uses the 20 ms Signalsmith interval for pitched Tonal and Texture clips. The 120 ms window and 64-frame processing quantum are unchanged. New warp settings use revision 2. Saved revision 1, including projects that omit the field, uses the original preset until the clip's **upgrade pitch** action is chosen. This uses the existing field and schema 18.
- Recording over existing Arrangement clips is refused, not layered. Starting a capture is refused if a track that has Session slot clips already holds Arrangement clips ending after the start, and publishing is refused if any recorded clip would overlap a clip on its track. Nothing is deleted, moved or overwritten, and the project is unchanged on refusal.
- Known limit: mixer events sit at absolute project ticks and are not tied to a clip's position. Recorded Session clips therefore refuse trim, split, copy and paste, duplicate, consolidate, insert silence and delete time (a lowercase status message says to delete the clip and record again). Moving a captured clip and deleting a whole clip are not blocked; a moved clip replays against its original mixer moves, and deleting every captured clip of a take prunes its mix on the next load. Time inserts or deletes entirely after the last captured clip are allowed.
- Version 18 → 19 (brief 350) adds Drum Rack banks, sample layers and pad routing. The original `pads` array remains Bank A. Optional `extra_banks` stores Banks B through D by fixed slot. Each pad can leave its original `sample` and `region` in place, or use a `layers` block with four slots and either stack or velocity split. Optional `pad_outputs` maps physical slots 0–63 to stable Group or Return track IDs. Missing or invalid destinations fall back to the rack output. Optional pad fields `fade_in_ms`, `fade_out_ms` and `reversed` apply linear fades and reverse to the playable sample span, or to each layer after its start offset. The fades are measured in source milliseconds, in playback order. Zero fade lengths and false reverse are omitted. A MIDI note may include an optional `step` object with `probability` (0–100 percent, default 100) and `offset_ticks` (signed ticks at the project PPQ, default 0). STEP calculates the offset from its selected division when edited. The clip ID, pad pitch and nominal tick seed the hit decision. When Commit Groove moves a probabilistic note, optional `probability_seed_tick` retains its original seed tick; older notes omit it and use their current tick. These additions are omitted at defaults, and the migration leaves old notes, pads and tracks unchanged.
- Version 19 → 20 adds optional note expression with a MIDI member channel and tick-relative pitch, pressure and timbre points. Each curve holds at most 16,384 points with strictly increasing non-negative ticks inside the note duration (the final tick may equal the note end) and 0–16383 pitch or 0–127 pressure/timbre values. Malformed curves in Arrangement, Session or take-lane clips are refused on load and save. The migration leaves existing notes unchanged and their expression empty. Earlier Rusty versions open known version-20 projects read-only. Saving a copy in an older version can omit expression.
- Version 20 → 21 saves the optional `mastering_recipe` name on each built-in effect inserted by a Master or bus recipe. For example, each of the three inserts from Clean Finish carries `"mastering_recipe": "Clean Finish"`. The name describes where the effect came from. Its current settings, enable state and position still belong to that effect. Ordinary effects omit the key. Older files open without labels because the original choices cannot be recovered from their settings. The label travels with the project without a preset library. The active macro panel and audition state remain local to the session. Older builds open compatible version 21 files read-only and can drop labels if you save a copy.
- A file from a **newer** Rusty (higher `schema_version`) opens read-only when the known model can be decoded. An unknown enum variant, such as a schema 5 track automation target read by a schema 4 build, may instead prevent opening. A newer file is never overwritten by the older reader. Keep old originals and use Save As for migration review.
- Saving always writes the current version (`ProjectSnapshot::to_json` / `project_to_json`). Downgrading to an older format is not supported.

### Rules for model changes (every agent)

1. A persisted model shape change needs a bumped `CURRENT_SCHEMA_VERSION`, a `vN_to_vN+1` function in `crates/daw-core/src/migrate.rs`, the previous current fixture retained, and a regenerated current fixture and key list. New fields still require `#[serde(default)]` so newer files can be viewed safely by older readers.
2. **Renaming or removing** a field, or **changing what a value means** (units, ranges, enum meaning), additionally requires the migration step to rewrite old documents explicitly.
3. `renaming_or_removing_a_saved_field_needs_a_migration` fails when a saved key disappears without these steps, and `every_fixture_opens_saves_and_reopens_identically` opens every fixture, saves it and compares the reopened project.

The existing optional track `group_id` also applies to Group tracks. It names
the immediate parent bus. The project loader rejects group-routing cycles.
Earlier builds that support only flat
groups reject a project containing nested buses. Arrangement folding is view
state and is reset on project load.

Audio tracks can save an optional `input_tap`, either `"Master"` or a
`Track` source with a track ID and `PreFx`, `PostFx` or `PostMixer` stage.
The field is omitted for physical inputs. An unresolved source stays silent
until an input is selected. An Audio clip can save `placement_offset_ns`
for a recorded start between musical ticks. Both fields are optional under
version 5. Earlier builds ignore them.

Fixtures in `crates/daw-core/tests/fixtures/projects/`: `v1-current` (every saved field: groups, mute/solo, effects with sidechain, input routing and channels, live plug-in state, drum rack, sampler, LNF-1, native params, automation, controller lanes, clip groove, Session slots, loop, tempo change, scale) and version 0 shapes derived from it: `v0-pre-group`, `v0-pre-input-channels`, `v0-pre-plugin-state`, `v0-wave1` (no loop, Session, groove or controller lanes) and `v0-blank-input-no-name`. `v2-current` adds plug-in inserts without a `uid`; `v3-current` adds a Return track, sends and a master chain; `v4-current` adds insert UIDs and plug-in parameter lanes, including one on a Return track. `v5-current` adds native instrument UIDs and native device, send and master automation targets. `v6-current` adds count-in and punch settings. `v7-current` adds explicit instruments and mixed effect ordering. `v8-current` adds automation segment shapes. The fixtures were generated from the model. `v9-current` is the last schema before take lanes; `v10-current` adds take lanes; `v11-current` adds one active `ab_sides` entry for the synth instrument.

## Device presets (.rustypreset)

Device presets are separate JSON documents, not project fields. The schema is
`{ format_version: 1, device_kind, name, author, tags, params, instrument?,
state_blob?, created }`:

- `device_kind` is `native_effect/<slug>`, `native_instrument/<bank>`,
  `midi_effect/<slug>` or `plugin/<format>[/<class-id>]`.
- Native effects and MIDI effects store stable parameter indices and their
  engine-unit values. Native instruments store the complete instrument payload
  (bank, starting preset name, native values, sampler/drum-rack/multi-sampler
  state), without the instance UID.
- `rack/audio` and `rack/instrument` use the optional `rack` payload. Recall assigns fresh instance IDs and remaps internal macro destinations. Source-track sidechain assignments belong to the project and are omitted from portable rack presets.
- Plug-ins store a normalized 0..1 parameter snapshot and an optional
  `state_blob` with `format`, `plugin_uid`, `sample_rate` and base64 worker
  bytes. The blob is validated through `PluginStateBlob` before use.
- User presets live under `$XDG_DATA_HOME/rusty/presets/<family>/` (default
  `~/.local/share/rusty/presets/`). Writes are atomic (temporary file then
  rename). Broken or wrong-type documents are reported and skipped; they never
  alter the active device.
- Favourites are an optional `favourites.json` index beside the preset folders.
  Factory effect presets are compiled into `daw_core` and are immutable.

## Saving, autosave and recovery

- Native projects use the `.rusty` extension. They still contain the same versioned JSON.
- Save and autosave take a `ProjectSnapshot` on the UI thread (tracks are shared through `Arc`; only tracks changed since the last undo check are copied) and serialize and write it on a background thread. Writes stay atomic: temporary file, `sync_all`, `rename`. Quitting waits for a running save.
- The main save is pretty JSON (readable diffs, about 23 ms and 10.6 MB for an 80-track, 50,000-note test project in a release build). Autosaves are compact JSON (about 6 ms and 3.6 MB for the same project).
- Autosaves go to `~/.local/share/rustie/autosaves/<name>-<hash>/autosave-<unix seconds>.rusty` for a saved project and to `autosaves/session-<random id>/` for unsaved work, at most once a minute while there are unsaved edits, and the newest 5 are kept. File → Recover lists them with their age. Failed autosaves leave the project revision eligible for a later retry.

- `pending_plugin_values` lists plug-in parameters that were set by hand while no worker ran, so that no saved plug-in state holds them: track, insert, plug-in, and parameter id with value. The next start of that plug-in gets them, and the state saved after it replaces them. The list is absent when empty. A Rusty from before 27 December 2026 ignores it.
- Rusty compares the project file with what it last read or wrote before replacing it, and asks when something else has changed it.

### Project folders, media manifest and relinking

A project saved through **Save As** (or a new project) uses a folder layout:

```text
<Name>/
  <Name>.rusty      the versioned JSON document
  manifest.json     media identity for this project folder
  media/            collected recordings, bounces and imported audio
  backups/          the original file, kept before a save changes its format version;
                    move it beside <Name>.rusty before opening it, so it finds its media
```

Saving in place keeps an existing flat layout and its references. **File → Collect All and Save** copies every referenced file that lives outside the project folder into `media/`, rewrites those references to portable relative paths, and reports the asset count and copied bytes. A Save As asks whether to copy media; choosing **Keep external links** leaves references absolute. Collection never deletes or rewrites a source file, deduplicates identical content, and verifies each copied file before the project file is replaced.

`manifest.json` (version 1) is a project-local, deduplicated asset list. Each entry records:

- `path`: relative to the project folder when the file is inside it, absolute otherwise.
- `size_bytes`: exact byte length.
- `quick_xxh3`: 16 hex digits, xxh3-64 over the little-endian byte size, the first 1 MiB and, for longer files, the last 1 MiB. Used to find candidates quickly.
- `full_xxh3_128`: 32 hex digits, xxh3-128 over every byte. Required before a relink is accepted.

Paths with a parent-directory component are rejected, and a symlink that resolves outside the project folder is rejected before any decoder opens the file. The manifest is written through a temporary file and rename; the project file remains the commit point and is replaced after all media copies and the manifest are synced.

If a referenced file is missing on open, the project still opens and stays editable. The MISSING MEDIA window lists each file and offers **Search folder…** (recursive size + quick + full checksum search), **Locate…** (verify one chosen file) and **Skip**. Skipped clips show a red MISSING body and play silence; their references and any saved plug-in state remain untouched, so a later save does not drop them. Relink only accepts a candidate whose size, quick hash and full hash all match the manifest; there is no name-only or size-only relink.

Limits: one `manifest.json` belongs to the folder, so keep one project per folder when relying on relink. A project saved before this format has no identity until its next save; a file that is already missing before that first save must be skipped and reimported, and collection still saves the project without that record. A `manifest.json` written by another tool or a damaged Rusty manifest is never overwritten: the project still saves, and the status line warns that media identity was not updated. Autosaves remain in the application data folder for recovery continuity; `backups/` is created for future project-local backup use.

## Ableton .als considerations (FUTURE)

- `.als` files are commonly gzip-compressed XML, but a container format is not a documented compatibility guarantee.
- Versioned, proprietary structures and plugin state require a legally obtained, curated fixture set.
- Aim first for a **read-only limited subset** (tempo, tracks, basic clips, notes), recording omitted fields.
- Preserve unknown nodes only with a tested round-trip strategy and stable IDs; never promise lossless import/export by default.
- No redistribution of Ableton presets, test projects or proprietary art without rights.

## Test cases to add

1. Save/reopen synthetic 2 audio + 2 MIDI track project at non-default tempo and scale.
2. Preserve IDs, clip offsets, mute/solo, velocity and scale override.
3. Gracefully flag missing audio and offer relink.
4. Reject malformed JSON, duplicates and excessive track/clip counts without corrupting open state.
5. Done: schema migrations are tested against generated fixtures (`project_fixtures.rs`). Add real files saved by released builds as they appear.
6. Security limits for untrusted paths, XML bombs and overlong documents before implementing interchange.

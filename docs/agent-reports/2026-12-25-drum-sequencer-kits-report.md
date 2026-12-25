# Rusty Agent Report: 25 December 2026 / Drum sequencer kits

> **Status:** Implemented. Listening is **not tested**: only the owner can accept the volumes and the sound.
> **Workspace:** `~/Projects/Rusty-wt/drum-steps`, branch `claude/drum-steps`
> **Agent and date:** Claude Code, 25 December 2026

## 1. What I implemented

Owner request, 25 December: a kit menu in the drum sequencer next to the bank menu, a classic eight-drum grid with a menu for more, kits that load with mixed volumes, and the recorded kits from the website.

| Area | Exact files | Change | Status |
| --- | --- | --- | --- |
| Kit menu | `studio_drum_kits.rs`, `studio_steps.rs`, `studio_drum_rack.rs` | One menu for the rack and the grid: recorded, synthesized and installed pack kits. A kit change keeps notes, other banks and pad outputs. | Working |
| Drums shown | `studio_step_lanes.rs`, `studio_steps.rs` | Eight classic drums by default, 4 to 16 by menu, saved in `drum-step-lanes`. A drum with steps is always shown. | Working |
| Mixed volumes | `drum_mix.rs`, `drum_levels.json`, `loudness.rs`, `examples/measure_drum_levels.rs` | A pad's starting gain comes from its measured loudness and its role in the kit. | Working; not listened to |
| Recorded kits | `recorded_drums.rs`, `assets/drums/` | Big Rusty Drums and Virtuosity Drums, 32 CC0 hits (6.2 MB) compiled into the program | Working; not listened to |
| Previews | `preview_render.rs` | Kit previews use the same volumes the next time they are rendered | Not rendered |

### How the volumes are chosen

`hit_loudness` is the K-weighted level of a hit's loudest 100 ms. Each role has a target against the kick: snare -3 dB, toms and second snares -5, clap -6, crash and conga -8, rim -10, percussion -11, open hat -12, ride and cowbell -13, closed hat -14, pedal hat and shaker -17. The kick sits at -8 LUFS. If the kick or snare would peak above -1 dBFS, the whole kit gets quieter and keeps its balance. The targets are an engineering judgment, not a published standard.

Each measured sound also stores the kick level of its kit. Kits that share a sound share that level, so one replaced drum moves no other drum's reference.

### While recording

An audio, MIDI or Session-to-Arrangement take refuses kits, instruments and pad sounds on every path: both kit menus (greyed out), library drops, hot-swap, the device loaders and the rack's own clear and drop. Before, a kit from the library could change the project while the running rack kept the old one.

At equal pad gain the closed hat of the built-in kits was only 9 to 12 dB below the kick, and the snare 0 to 6 dB below it, so the balance differed from kit to kit.

### Recorded kits

The source files were downloaded again from the pinned commits and every Git blob hash matched the website's credits. The kits use the website's hits, trims and fades, from the lossless originals.

## 2. Current state and real screenshots

The compiled app ran in a private Xvfb display without sound devices, on a copy of the showcase project. The eight rows and the velocity strip fit the default panel at 1280 and 1900 px without scrolling. The kit menu opened from the grid. Virtuosity Drums loaded with kick 85%, snare 100%, closed hat 28%, open hat 31%, crash 35% and ride 34%, and the steps stayed. The captures are in `/tmp/ui2` and are not committed.

## 3. Verification

| Check | Observed result |
| --- | --- |
| `cargo fmt --all -- --check`; workspace Clippy with `-D warnings` | Passed |
| `python3 scripts/test-local.py` | 3,332 passed, 0 failed, after merging main and the review fixes |
| `rt_no_alloc` in release | Passed |
| Script tests, source layout, licence compliance, notices | Passed |
| Volume balance | A test renders every built-in voice and compares its measured level with the target |
| Audio device, headphones, listening | **Not tested** |

## 4. Known issues and limitations

- Levels are known for the built-in kits and for the Octal, Phazite and Stargate packs. Kits of other packs load at 100%, as before.
- Big Rusty Drums is about 4 dB quieter than the other kits, because its recorded kick and snare have sharper peaks.
- The recorded kits have one hit per pad, as on the website: velocity changes the volume, not the recording.
- Karoryfer Acoustic 2 in the Stargate pack has a kick sample on its open hat pad. The pack tool guessed that from the file name; not changed here.

## 5. What remains: next priorities

- P1: the owner listens to the kits and says which drums should be louder or quieter. The targets are one table in `drum_mix.rs`.
- P2: velocity layers for the recorded kits. The rack can already play them; the upstream libraries have the recordings.

## 6. Git state and deliverables

- Branch `claude/drum-steps` from `origin/main` 5d448cb. See the pull request for the commit.
- Secret and privacy check: the changed files hold no local paths, names or credentials.

## 7. Next-agent handoff

After changing a drum voice, run `measure_drum_levels` and commit `drum_levels.json`; otherwise `every_factory_kit_loads_with_the_balance_of_a_miked_kit` fails. The device strip in the Channel tab is separate work that follows this branch.

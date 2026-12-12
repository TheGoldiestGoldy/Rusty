# Recorded-instrument catalogue audit (brief 400-A)

Read-only audit of the installed factory content, 12 December 2026. Base: `origin/main` d89532a. No audio, DSP, UI, schema or dependency change.

## Slice 1 — content root and inventory

- **Content root:** `~/.local/share/rusty/content` (default of `tools/content/rusty_content.py`: `RUSTY_CONTENT_DIR`, else `$XDG_DATA_HOME/rusty/content`). `RUSTY_CONTENT_DIR` was not set on the audit host.
- **Registry:** `installed.json` lists 15 packs. Each pack directory holds `pack.json` (manifest: licence, source, `instruments`, `skipped_instruments`) and `index.json` (per-asset sha256, rate, duration).
- **Tools read:** `tools/content/rusty_content.py` (`list|fetch|build|verify|remove|report`), `write_third_party_content.py`, `CONTENT_SOURCES.json`, `crates/daw-core/src/sfz.rs` (`SUPPORTED_OPCODES`), `crates/daw-engine/src/bin/rusty-sfz-check.rs` (`--json`, `--render`).
- **`rusty_content.py verify` (read-only, all 15 packs):** 0 missing, 0 changed files.
- **`rusty_content.py report` totals:** 11,873 assets, 11,103 unique, 15,519,285,167 installed bytes, 16 kits, **284 `instruments` entries in `pack.json` manifests**, 54 loops. The 284 is today's manifest count, but it is a count of SFZ files, not of recorded or distinct instruments (it includes Electrophones synth patches, keyswitch wrappers and articulation variants of one instrument).

| pack | manifest instruments | skipped |
| --- | ---: | ---: |
| ganjo | 1 | 0 |
| karoryfer-fashionbass | 4 | 0 |
| karoryfer-growlybass | 7 | 0 |
| karoryfer-swagbass | 5 | 0 |
| meta-nylon-guitar | 1 | 0 |
| meta-piano | 1 | 0 |
| meta-steel-guitar | 1 | 0 |
| salamander-drumkit | 8 | 0 |
| salamander-grand-piano-v3 | 2 | 0 |
| vcsl | 179 | 4 |
| vsco-2-ce | 75 | 0 |
| octal-house-core, oculus-audio-pack-1, phazite-sounds, stargate-sample-pack | 0 (kits/FX only) | 0 |

No installed SFZ uses `#include` or `#define`; `default_path` appears in 75 files (VSCO).

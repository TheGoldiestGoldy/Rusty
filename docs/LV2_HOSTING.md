# LV2 hosting, state and export (launches 290 and 300)

## Packaging

- Runtime: `liblilv-0` (with Serd, Sord, Sratom and Zix) must be present where `rusty-plugin-host` runs; the UI process never links it. CI installs `liblilv-dev lv2-dev` (`.github/workflows/ci.yml`). A Flatpak build needs a Lilv module chain (Lilv, Serd, Sord, Sratom, Zix, LV2) in its manifest. Licences are in `docs/DEPENDENCIES.md`.
- Plug-in windows: Rusty does not host `ui:X11UI` or external UIs and does not depend on Suil. The generic parameter card is the editor. Window hosting would be a separate, reviewed change (new dependency, or direct X11 hosting in the isolated worker).
- Tests compile the in-tree C fixtures (`crates/daw-plugin-host/tests/fixtures/05-lv2`) with the system C compiler and `pkg-config --cflags lv2`; no binary fixture is committed.

## Saved state (`FORMAT_LV2`)

The blob is opaque to the project file (`PluginStateBlob`, format `lv2`), so the saved project schema does not change. Inside it (`RLV3`):

- property keys and types are stored by URI, never by the per-process URID, so a cold reopen in a new process means the same thing; stored `atom:URID` values are kept as URIs. Legacy `RLV2` blobs from launch 290 still load;
- files a plug-in writes with `state:makePath` live in a private scratch folder (system temp directory, mode 0700, named `rusty-lv2-state-<pid>-<n>`). A normal worker exit removes it; a worker killed by a timeout or a crash skips that, so the next worker sweeps folders whose pid is no longer running (never a live worker's, never a link or a differently named folder) and are carried inside the blob; `state:mapPath` abstract paths are relative to that folder; a path that leaves the folder, a link, or a special file is refused;
- control-input port values are saved by port symbol, as LV2 hosts do, so plug-ins without a state interface keep their knobs;
- the whole blob must fit the 256 KiB native-state limit (`MAX_PLUGIN_STATE_BYTES`). A plug-in whose files exceed it fails to save with an error. Raising the limit is an owner decision.

## Export

Project export runs LV2 inserts through the offline bridge (the worker waits for each block; no deadlines). The Plug-in clip render uses `render-lv2-effect` and `render-lv2-midi` in the worker. Both use the same instance, port and block code as playback; the effect render receives the project tempo so tempo-synced effects match playback.

# Brief 170 MIDI effects

Schema 9 saves the ordered MIDI effect list on MIDI tracks. Schema 8 projects
open with an empty list. RANDOM uses the project name and the device UID for
repeatable playback and export. The schema 9 fixtures exercise device IDs,
settings, bypass, order and shaped automation.

ARP, CHORD, SCALE, NOTE LEN, RANDOM, VELOCITY and PITCH appear in the searchable
MIDI FX Library category. The Channel places their cards before the instrument.
Enabled device parameters appear in the Arrangement automation picker.
Playback, Session, monitored MIDI and WAV export use the same graph processors.

The control thread prepares MIDI FX state for tracks with a populated chain.
A graph node without a chain uses 328 bytes on x86-64, down from 37,192 bytes
with inline state. The callback uses bounded note ownership and event storage.
Compatible graph edits preserve pending notes and release timers.

Local verification covers schema compatibility, all seven parameter tables,
shaped automation at five callback sizes, sample-identical seeded WAV export,
Session playback and stop, and graph handover, stop, loop wrap and device
removal. The release allocation suite includes a dense all-device chain.
The hardware MIDI and listening flows remain open. The host has no
controller-to-parameter MIDI Learn workflow. Synced subdivisions use the project opening BPM and meter. Loop wrap
clears live-held voices on affected tracks as well as Arrangement voices.

## Installed smoke follow-up

The first merged candidate, `4e26991`, installed and opened correctly, but the
Library rendered only seven category tiles. `BrowserSection::MidiFx` existed
and the MIDI FX list branch existed, yet `BROWSER_SECTIONS` omitted the category,
so no MIDI effect could be dragged onto a track. `add_midi_effect` also had no
call site.

`363f415` adds the eighth `MIDI` tile, removes the unused duplicate category
table, and adds a headless regression that renders the category and all seven
devices. The installed pair `363f415a5cca` shows the tile; dragging ARP onto a
MIDI track places its card before the instrument. Workspace passed 1,018 tests
with 36 ignored. Release passed 12 lifecycle and 53 callback allocation tests.
Strict Clippy and formatting passed. Independent exact-head review, merge and
owner listening remain outside this smoke.

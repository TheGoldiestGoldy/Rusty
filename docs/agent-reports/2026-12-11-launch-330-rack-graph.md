# Brief 330 audio rack graph checkpoint

## Implemented

The graph builder expands a prepared audio rack into one path per branch and a sum node. It keeps all branch routes connected for plug-in delay compensation. Internal graph IDs derive from the owning graph node and saved rack, chain or insert identity. Compilation rejects node collisions and stops before exceeding the graph node limit.

The graph resolves nested normalized macro mappings before rendering. Mapped native and plug-in values use their existing parameter dispatch paths. Automation curves keep their shape and chase phase across reversed endpoints. The chain selector applies to branch routes and restores its saved value when automation clears.

The project now rejects multiple instrument occupants and collisions between native rack IDs and other native device IDs. External plug-in IDs remain local to the track.

## Verification

- Integrated main `c93a5191a1fb7ae36a7a4a406ab6f8f0d6333c97` into the existing branch before editing. The branch still uses provisional schema 12.
- Six focused core tests passed, including the instrument position and native ID validation regression.
- Four focused engine tests passed. They cover sum level, a nested rack with actual limiter delay, exact macro curve chase with a reversed range, and selector automation including restoration to the saved value.
- The release callback allocation test passed. The test drives a macro lane through the Arrangement sequencer and compares playback and offline output sample for sample.
- The locked shared target was used. Post-build storage check was 36.09 GB of 60 GB. Git whitespace validation passed.

## Resume

The prepared rack expansion still needs the app's normal compiler and UI entry points. The next integration needs to preserve pre-FX, post-FX and post-mixer track endpoints, group and return routes, plug-in state and sidechains, child automation ownership, MIDI splitting and existing serial state adoption. The release fixture covers native parallel audio and a sequenced macro. A real plug-in, instrument rack, user-facing edits and owner listening remain open.

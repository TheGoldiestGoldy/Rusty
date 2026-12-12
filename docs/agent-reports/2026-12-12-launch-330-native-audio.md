# Brief 330 native audio compiler checkpoint

The normal Studio compiler now wires native parallel racks on Audio tracks into a track's FX path. Saved native leaf and macro automation use the existing Arrangement sequencer. An ordinary WAV project with a reversed Utility mapping was saved, reopened and rendered through this path. Its fixture checks the level of every interleaved callback sample.

The focused `daw-ui` test `saved_audio_rack_and_macro_use_the_normal_studio_compiler` passed on a fresh compile against the reserved worktree. The earlier engine checkpoint also passed strict core and engine Clippy, its focused graph tests and the release callback guard. Git whitespace validation passed.

The Group and Return expansion is preserved as a worktree diff for a later build. Its combined regression was canceled while waiting for the shared lock after the storage gate reached 40.05 GB. No new build was started. The branch was left local so the integration lane could work on brief 380 and its schema boundary. Instrument and external plug-in racks, route-safe serial flattening, child sidechains, macro control editing and physical acceptance remain open.

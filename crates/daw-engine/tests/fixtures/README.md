# Engine regression fixture

`qa-two-programs.sf2` is a generated test bank with mathematically synthesized sine and square waves in General MIDI programs 0 and 1. It contains no sourced sample audio or recordings. It is used only by the allocation and MIDI ordering regression test.

`audio/tone.*` and `audio/tagged.*` are 0.05 s of a generated 440 Hz sine, made with FFmpeg's `lavfi` source. The tagged files also carry the title "Tone" and a generated black square as their picture. They contain no recordings. `hostile_audio.rs` damages copies of them.

# Rusty patch for vst3-host 0.11.1

This copy comes from the crates.io `vst3-host` 0.11.1 release, at upstream revision `6c64cdffc6740cce0b4c5b6916724697b0ef9ff8`. The original MIT terms are in `LICENSE`.

Rusty uses the in-process host inside its isolated plug-in worker. The patch exposes scoped processor and controller handles for that worker. The existing unsplit API remains available for load, scan and offline callers.

## Listing every audio class

`list_audio_classes` reports each audio processor in a bundle without creating
any of them. Upstream reports only the first. The per-class metadata reading is
shared with `probe_plugin_info` through `class_detail`.

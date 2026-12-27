# Rusty patch for pulseaudio 0.3.2

This copy comes from the crates.io `pulseaudio` 0.3.2 release, at upstream revision `dc9c95f3d5f9c05fd962e7d0a028233ab42d8abc`. The original MIT terms are in `LICENSE.md`. Examples and project housekeeping files were removed.

The only source change is in `src/client/reactor.rs`. Upstream clears a 1 MiB buffer before every read from the server, and reads at least twice for each wake-up. With a stream open that is about 1,000 reads a second, and it was most of the processor time Rusty used while idle. Rusty clears the buffer once and keeps count of the bytes in use. The buffer still grows by 1 MiB when one message fills it.

0.3.2 was the newest release on 27 December 2026. Remove the copy and the `[patch.crates-io]` entry once a release no longer clears the buffer for each read. `crates/daw-ui/src/studio_pulse_client_tests.rs` checks it.

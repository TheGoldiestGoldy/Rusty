# Developer setup

Rust edition 2024; declared minimum Rust 1.89. Use a current compatible Linux Rust toolchain. The native development baseline is CachyOS/Arch; CI uses Ubuntu. Other environments require validation.

```bash
git clone https://github.com/TheGoldiestGoldy/Rusty.git
cd Rusty
cargo build --locked --release -p daw-ui -p daw-plugin-host
./target/release/daw-ui
```

Build the UI and worker together. Runtime file dialogs use `zenity`; plug-in inspection uses GNU `timeout`. Install native development libraries for ALSA, JACK/PipeWire-JACK, PulseAudio and X11/Wayland/OpenGL. Choose the JACK provider appropriate to the existing audio stack; do not replace the audio stack just to compile.

On a Wayland desktop Rusty runs under XWayland, because its windowing library has no file drag and drop on Wayland. It stays on Wayland if the X server cannot be opened or `libxkbcommon-x11` is missing. Set `RUSTY_WAYLAND=1` to run it as a native Wayland client. If the interface is the wrong size under XWayland, `WINIT_X11_SCALE_FACTOR` overrides the scale.

The [CI workflow](../.github/workflows/ci.yml) lists the Ubuntu development packages. Verify the actual workflow filename if adapting these instructions to another branch.

```bash
cargo fmt --all -- --check
cargo test --workspace --locked
cargo clippy --workspace --all-targets --locked -- -D warnings
python3 scripts/check-source-layout.py
```

Some tests behave differently on a computer with a sound card. `python3 scripts/test-local.py` runs the same tests without access to sound devices, as in CI. It needs `bubblewrap` and `xvfb`.

For a versioned local installation from clean committed source, use `./scripts/install-rusty-local.sh`; see [installation](RUSTY_DESKTOP_INSTALL.md). Source publication does not automatically upgrade the desktop app.

Use a separate branch/worktree per change. Inspect existing edits first. Preserve realtime bounds, project IDs, source media and old saves. Report source/automated/native/hardware/listening evidence separately. See [contributing](../CONTRIBUTING.md), [agent instructions](../AGENTS.md) and [handoff](AGENT_HANDOFF.md).

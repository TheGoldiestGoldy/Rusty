# Rusty system requirements — provisional
Assessment: 2026-12-13. Source baseline: acf40f99b73012cda28c4a540f53f6b4ba110814.
All agents should consult this canonical assessment before quoting requirements; reassess after material engine, UI, plugin or library changes. Estimates are not certified.

| Component | Estimated minimum (light projects) | Recommended | Heavy production | Confidence |
|---|---|---|---|---|
| CPU | 4-core x86-64 | 6–8 modern cores | 8–16 cores | low/moderate |
| RAM (whole system) | 4 GB | 16 GB | 32 GB+ | low/moderate |
| GPU | compatible integrated OpenGL graphics | modern integrated graphics | dedicated GPU optional | low; no iGPU test |
| Free storage | 2 GB excluding libraries/projects | 20 GB SSD | 100 GB+ SSD | moderate as planning allowance |
| Display | 1280×720 | 1920×1080 | 1440p+ | low; layout unqualified |
| Audio | compatible system audio | low-latency interface | dedicated interface | moderate |
| OS | compatible 64-bit Linux | current Linux distribution | same | high for Linux target, low for exact distro floor |

Windows/macOS/ARM not qualified. Rust 1.89 is a source-build requirement, not runtime. Baseline manifests use eframe/glow, Wayland/X11, CPAL/PulseAudio and optional native PipeWire. Exact driver/library floors untested.

## Direct observations (2026-12-13)
- Test workstation: i7-10700F, approximately 32 GB RAM. Installed build acf40f99b730 directory 49 MiB (UI 39 MiB, plugin host 9.9 MiB rounded); excludes dependencies and content.
- Running older build b78bbf9492f0: /proc VmRSS 35,852 kB (~35 MiB), VmHWM 144,436 kB (~141 MiB), 35 threads. Workload unknown; not current-build or whole-process-tree memory. No disruptive relaunch performed.
## Historical evidence
- [Multicore report](docs/agent-reports/2026-12-01-maturity-1-multicore.md): 4-core cloud container, 80 tracks EQ8+comp 34.8% single-core vs 12.4% multicore benchmark metric; 126-node mix 24.4% vs 9.1%. Synthetic render excludes callback wake overhead and RT qualification.
- [Stress report](docs/agent-reports/2026-12-01-marathon-04-stress.md): 48 kHz/128 frames, 16-track beat with 3 workers mean 9.7%, p99 19.0% of callback deadline, 155 overruns; 128 tracks mean 55.7%, p99 332%, 14,963 overruns. Shared cloud scheduling confounds results; no physical audio qualification.
- [Test matrix](docs/TEST_MATRIX.md), [known limitations](docs/KNOWN_LIMITATIONS.md), root Cargo.toml and crates/daw-ui/Cargo.toml.
## Qualification
Overall confidence low for exact minimum, moderate for recommended planning tier, high for measured package footprint and older-process RSS. No calibrated probabilities.
Test low-end 4-core/4 GB integrated GPU Linux, then 6–8-core/16 GB and 8-core+/32 GB. Record release SHA, CPU, RAM, GPU/driver, backend, worker priority and library size. Light 8-track, ordinary 24–32-track, heavy 64+ track projects; separately test external plugins and sample-heavy sessions. Test 44.1/48 kHz, 128/256/512 frames, 30 minutes per target workload with playback, recording, editing, save/reopen. Proposed gates: zero audible dropouts, reported XRUNs/deadline misses, p99 callback <70% deadline, no crashes or sustained swap pressure; measure whole process tree RSS/PSS, UI responsiveness and physical latency separately. Publish lowest reproducibly passing configuration only after tests. Build disk requirements are separate; sound libraries and plugins have variable resource needs.

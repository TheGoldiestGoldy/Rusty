<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: sampler parameter metadata checkpoint

## Implementation

`daw-core::sampler_params::SamplerParam` assigns the sampler's existing atomic cell order stable indices 0–17. Its metadata exposes names, engine limits, existing state defaults, units, and normalized conversion; a core `DeviceParamInfo` generalizes the previous effect type while retaining its old alias. The sampler engine reads the shared limits when constructing playback parameters; paired start/end validation retains its previous 0.001 gap. A focused engine test verifies every index against its existing atomic cell value. No saved format, atomic wire order, UI or automation behavior changes.

## Verification

Rust 1.97.0: workspace 677 passed, 0 failed, 16 ignored; strict workspace Clippy and formatting passed; release `rt_no_alloc` 37 passed; `git diff --check` passed. No human listening or new playback/export automation parity is claimed.

## Limitations and handoff

The sampler editor still has its existing narrower knob limits for some time controls and has not yet been changed to consume this metadata. Drum rack needs a durable pad-scoped identity; multisampler needs a contract for its four existing atomic fields. No automation target, live dispatch or lane UI exists yet for these devices. All of 07A and 07 remain incomplete; follow the format merge gate when changing the saved model, and add seek/loop/export parity and real-time tests when dispatch is implemented.

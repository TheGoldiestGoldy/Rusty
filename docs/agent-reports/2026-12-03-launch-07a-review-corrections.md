<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: independent metadata review corrections

An independent review identified three issues in the parameter-contract checkpoints. This change restores the public `daw_engine::native::ParamFormatter` alias and adds a downstream-style integration test. It lists recognized LNF-1 and mda instrument parameters even when an older saved assignment omits its optional parameter array. It also derives each native parameter's reset default from the selected preset, matching the existing device editor, with the first preset as the fallback.

All native preset tables now have one owner in `daw-core`; the engine and editor use those same tables. The independent reviewer compared every moved preset name, order and value against the pre-move commit: 8 piano, 5 electric piano, 52 JX10 and 32 DX10 presets matched. Tests cover missing-payload instruments and a case-insensitive non-first preset. A first strict Clippy run caught an unused import introduced during the move; it was removed before the final run. Rust 1.97.0 full workspace: 682 passed, 0 failed, 16 ignored; release `rt_no_alloc`: 37 passed. Following the final metadata-only knob-reset addition, strict workspace Clippy, formatting, diff check and both focused rack metadata tests passed. No serialization or automation behavior was added.

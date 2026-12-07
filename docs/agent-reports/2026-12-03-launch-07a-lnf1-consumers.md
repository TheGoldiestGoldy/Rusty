<!-- SPDX-License-Identifier: GPL-3.0-or-later -->

# Launch 07A: independent LNF-1 parameter consumers

The LNF-1 store previously consumed a shared changed flag with `swap(0)`, so only the first instrument instance rendering after an edit could observe that edit. This change publishes a generation counter and lets each instrument track its own last-seen generation. A regression renders two consumers in both orders after successive edits. The release allocation guard now renders two consumers from one store.

This preserves the existing whole-bank update semantics; it does not solve concurrent writers overwriting separate fields, frame-accurate automation, or crossfade identity. Values remain relaxed atomics, with release/acquire generation publication; a concurrent bank write can be observed partially for one render and is refreshed after the generation changes. No project format or user-facing control changed. Rust 1.97.0: workspace 685 passed, 0 failed, 16 ignored; strict workspace Clippy, formatting and diff checks passed; release `rt_no_alloc` 37 passed. No physical listening is claimed.

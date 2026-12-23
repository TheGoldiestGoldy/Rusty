# Drum synthesis research

> Absorbed from `skills/drum-synthesis-research/SKILL.md` in the 2026-12-10 export. Body is unchanged. Read this for drum-related research, evaluation or engine changes. Paths are relative to `drum-synthesis-research/`.

Use the user's supplied reference as a standing starting point for drum-related work. Develop evidence through source inspection, measurements and listening where available. Distinguish published facts, implementation observations and proposed design choices.

## Read the right reference

1. Read [the original drum character reference](references/drum-character-reference.md). Preserve its content and qualification that numeric ranges are heuristic.
2. Read [verified corrections and working rules](references/verified-corrections.md). Apply the corrections when a claim in the original is overbroad.
3. For synthesis architecture, implementation, evaluation or data choices, consult the relevant sections of [the research and execution plan](references/research-and-execution-plan.md). It contains a dated engine audit and 28 primary-source entries. Read its contents list first and load relevant sections.
4. For current technical or scientific questions beyond these notes, consult primary papers, academic author material, standards or official source/documentation. Verify current source and data licensing separately from a paper's license.

Do not treat this retained material as exhaustive expertise or as an updated description of a newer product release. Update a claim when stronger evidence warrants it, retaining the source and uncertainty.

## Establish the actual product state

Resolve the current Rusty drum kit creator or DrumForge skill using the active skill catalog and installation metadata. Read its current instructions and actual bundled engine before implementation or claims about its behavior. Use its authorized owning source for edits, not an installed cache.

The retained baseline is engine 0.2.1 inspected on 8 December 2026. It is not the improvised fallback used for an earlier chat ZIP. Recheck the version and source hash before applying dated observations.

Use the existing generator and preview/export workflow. Never silently replace a missing engine with an invented one. Distinguish a plan, an implemented change, verified exports and listening-validated sound.

## Apply the user's product priorities

- Preserve original procedural audio and efficient offline rendering unless the user explicitly changes scope.
- Evaluate acoustic resemblance, electronic character, genre usefulness, kit balance and preference separately.
- Build on existing instrument-specific and modal components; prioritize excitation, coupling, articulation and gain policy over larger mode counts or extra presets.
- Treat Natural-to-Machine as a synthesis macro. Keep performance timing separate.
- Preserve the established standard preview when generating kits: exactly twenty seconds, 120 BPM, ten 4/4 bars, kick on 1 and 3, snare on 2 and 4, closed-hat eighth notes, fixed event gains and first variation. Add diagnostic probes separately.
- Separate design variations, velocity layers and repeated strikes of one instrument. Preserve stable instrument identity and deterministic component random streams.
- Preserve intentional kit balance. Match corresponding comparison clips at playback, rather than normalizing all instruments to the same perceived loudness.
- Test reconstruction headroom on final PCM, not only stored-sample peaks. Label the chosen ceiling and meter as project policy; do not imply every playback path is proven safe.
- Use targeted baseline and candidate comparisons. Numeric feature values and unique hashes do not prove good sound.
- Keep artifact and dataset growth bounded. The retained plan proposes a 250 MB experiment cache; do not bulk-download E-GMD or other corpora without a concrete justified need. Preserve user recordings and unique work.

## Choose an evidence-producing next step

For improvements, identify the voice, desired use and observable failure first. Freeze settings and preview events. Change one causal component, measure the relevant numerical behavior, and provide level-matched blind comparisons when listening is available. Report missing listening evidence directly without inventing subjective judgments.

Use quality-model training only after independent labels and a demonstrated need exist. Do not equate embeddings, genre classification, synthetic Natural/Machine labels or acoustic complexity with human preference.

For a plan, provide ordered work packages, exact starting functions/files, dependencies, deliverables and acceptance gates. Preserve the difference between work completed and proposed work. For a requested implementation, complete the authorized changes and checks instead of stopping at a proposal.

## Maintain the reference

Retain the original supplied file intact. Put corrections, source dates, limitations and accepted engineering decisions in its companion references. Keep long technical research outside this short workflow. Save personal skill changes through the supported skill workflow, preserving other skills.

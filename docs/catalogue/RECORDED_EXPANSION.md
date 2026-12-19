# Recorded catalogue expansion status (brief 400-C)

Status on 13 December 2026: **batch 1 admitted and checked**. Johnny approved the download of the 23 leads, each subject to its licence check. All 23 passed the licence read at a pinned commit (LICENSE file CC0 1.0 or CC BY 4.0, no NC or ND wording). 22 were added to `CONTENT_SOURCES.json`, fetched, built and hash-verified (0 missing, 0 changed). Karoryfer Scarypiano was left out because its samples are the University of Iowa piano run through a processor, not a plain recording. The catalogue now lists 379 patches. `rusty-sfz-check` and the acceptance rules give **290 candidates** (up from 279), 61 needs_review and 28 rejected. The 400 to 500 target is **not reached** (gap of 110 to the low end). After 400-D added CC conditions, `set_ccN` and amplitude/pan CC modulation (19 December 2026) the counts are **290 candidates, 58 needs_review, 31 rejected**: no patch was recovered, and three controller-gated patches now render silent at the fixed checker phrase, which sends no controller other than the sustain pedal.

Why so few of the new patches count: 19 of the 22 packs use SFZ opcodes the multisampler does not play yet (CC-driven filters, LFOs, envelopes, curves), so the rules mark them needs_review rather than candidate. Their samples are installed and verified. Four Headroom Piano programs and the Shinyguitar main program failed to load in the checker (ARIA-only mapping, and a `$sample_dir` define set only by the Sforzando bank). Only Emilyguitar (4), Pastabass (4) and D. Smolken Double Bass (3) added candidates. No acceptance rule was relaxed. Playing the needs_review patches faithfully needs engine work on those opcodes, a separate brief.

## Verified baseline

`docs/catalogue/recorded-baseline-v1.json` lists every installed pack with its pinned revision, licence, `pack.json` and `index.json` SHA-256, installed bytes, and candidate and rejected patch counts. It also lists every non-candidate row with its reasons (currently 89 non-candidate patches plus four skipped upstream instruments) as derived from the current catalogue and acceptance files. Regenerate or check it with `python3 tools/content/rusty_baseline_ledger.py --check docs/catalogue/recorded-baseline-v1.json`.

## Gaps by family (candidate patches)

guitars 3, brass 14, world 16, basses 16, piano_keys 20, organs_accordions 28, mallets_bells 32, strings 34, woodwinds 45, percussion 71. Guitars are the thinnest family.

## Candidate batch 1 (dry run, 25 repositories)

Lead: the sfzinstruments organisation listed on sfzinstruments.github.io. Read through the GitHub API only. Sizes are git repository sizes including history, not installed sizes. GitHub licence tags are hints; each pack still needs its licence evidence file read at a pinned commit before admission. Recording kind is unverified for every row (no README was read).

| Repository | Family | Licence tag | Repo size (MiB) | Status |
|---|---|---|---|---|
| karoryfer.black-and-green-guitars | guitars | CC0-1.0 | 444 | lead |
| karoryfer.emilyguitar | guitars | CC0-1.0 | 99 | lead |
| karoryfer.shinyguitar | guitars | CC0-1.0 | 351 | lead |
| Project16Rickenbacker4001 | basses | none | 340 | quarantine |
| karoryfer.big-little-bass | basses | CC0-1.0 | 251 | lead |
| karoryfer.black-and-blue-basses | basses | CC0-1.0 | 962 | lead |
| karoryfer.meatbass | basses | CC0-1.0 | 244 | lead |
| karoryfer.pastabass | basses | CC0-1.0 | 300 | lead |
| karoryfer.sneakybass | basses | CC0-1.0 | 325 | lead |
| dsmolken.double-bass | basses | CC0-1.0 | 253 | lead |
| karoryfer.war-tuba | brass | CC0-1.0 | 104 | lead |
| karoryfer.bear-sax | woodwinds | CC0-1.0 | 124 | lead |
| karoryfer.weresax | woodwinds | CC0-1.0 | 188 | lead |
| MTG.SoloSax | woodwinds | CC-BY-4.0 | 100 | lead |
| Ixox.Flute | woodwinds | CC-BY-4.0 | 9 | lead |
| karoryfer.squidpipes | woodwinds | CC0-1.0 | 42 | lead |
| karoryfer-bigcat.cello | strings | CC0-1.0 | 126 | lead |
| aliexpress-erhu | strings | CC0-1.0 | 78 | lead |
| cithara-barbarica | world | CC0-1.0 | 168 | lead |
| hungarian_zither | world | CC0-1.0 | 661 | lead |
| Osiris_Piano | piano_keys | CC0-1.0 | 437 | lead |
| BengtNilsson.HeadroomPiano | piano_keys | CC-BY-4.0 | 134 | lead |
| karoryfer.scarypiano | piano_keys | CC0-1.0 | 341 | lead |
| jlearman.SteelDrum | mallets_bells | Unlicense | 38 | quarantine |
| body_percussion | percussion | CC0-1.0 | 37 | lead |

Batch 1 totals about 5.9 GB (decimal) of git data for the 23 leads. That is more than the 40 GB storage stop line allows alongside current usage, so a download would need an explicit owner approval of source list and size, a pruned fetch, and a storage check. Two rows are quarantined now: Project16Rickenbacker4001 has no licence tag, and jlearman.SteelDrum is Unlicense, which is not on the allowlist. Repositories with no licence tag or NOASSERTION elsewhere in the organisation were not listed.

## What approval would unlock

An owner decision on the 23 leads (or a subset) lets `rusty_content.py` add them to the registry with pinned commits, build packs, run `rusty_catalogue.py` and `rusty-sfz-check`, and admit each patch that passes. How many patches this adds is only known after admission.

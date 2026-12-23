# Provenance and checksums

23 December 2026. Published to the public repository. Home-directory paths became `~`, and the owner's full name and computer name were generalised, so files marked `verbatim` below can differ from the export in those words only. The drum kit scripts carry reviewed DevSkim notes in comments, and `render_chart.py` now writes the snapshot only after the chart renders. `SOURCES.sha256` now covers the files as published. The table keeps the original export hashes.

15 December 2026. The manifest below records the original export. Local routing, handoff, coordination and chart instructions now point to the live policies. The recorded hashes remain historical.

Every file in this skill came from `Rusty-Skills-Export-2026-12-10.zip` (Desktop, 2026-12-10). Nothing was re-authored. `verbatim` files are byte-identical to the export; the four converted files only lost their portable frontmatter and gained a title line, so their body text still matches the source.

Local change, 11 December 2026: `SKILL.md` (the router, which is not from the export) gained hard rule 8 and a route row that point to the separate `rusty-design` skill. No exported file changed.

Excluded on purpose:

- `legacy/create-drum-kit/` — the export's own README says this historical copy must not be installed.
- `skills/rusty-progress-chart/agents/openai.yaml` was kept, but it is ChatGPT UI metadata that OpenCode ignores.

| This skill | Export source | Treatment | SHA-256 (export) |
| --- | --- | --- | --- |
| `references/project-context/AGENTS.md` | `project-context/AGENTS.md` | verbatim | `82f4e6157fd51ff97828e3bdecf9b596145c1e3ad13ea3929cf0c04972d98cf1` |
| `references/project-context/EXECUTION-CONTRACT.md` | `project-context/EXECUTION-CONTRACT.md` | verbatim | `c3f9c292f913eeb3b9d2b434cfacdf83edaff9c2955ef8b87daea846e12d0e3e` |
| `references/project-context/EXECUTION-ORDER.md` | `project-context/EXECUTION-ORDER.md` | verbatim | `9587bd2832a22b7048fde37903b88f455906512cb255388c6db23c648d0d542b` |
| `references/project-context/LAUNCH-PROMPT.md` | `project-context/LAUNCH-PROMPT.md` | verbatim | `02e648cb679d5ebcb635719f11aed0848eef1fc7d0763383c78b6170f3324858` |
| `references/project-context/MODEL-ALLOCATION.md` | `project-context/MODEL-ALLOCATION.md` | verbatim | `e4e28e49fd12b5bebede3fc73e7de29698b52ac47d0fdcc8c643baca7917857a` |
| `references/project-context/STORAGE-POLICY.md` | `project-context/STORAGE-POLICY.md` | verbatim | `375f162c7e49f9342ba31bdb759053ff5d888b17ab99777390abe39a2474dc0c` |
| `references/usage-handoff.md` | `skills/rusty-usage-handoff/SKILL.md` | frontmatter removed, title added | `1561504b45d4f25b69fd353303fada91f54d090b54a40bab0564437a62e4ded5` |
| `references/brain-and-hands.md` | `skills/skill-brain-and-hands/SKILL.md` | frontmatter removed, title added | `d242de4cb80367ae85064fdfac89fd19d0445a5668771a101469507e4ebf960e` |
| `drum-kit/GUIDE.md` | `skills/create-drum-kit/SKILL.md` | frontmatter removed; one sentence reworded to name this skill's directory | `6038bdaca4352b2a1aa6cd674d8ae3da35304716bd1152ef4e1aa080114010aa` |
| `drum-kit/assets/creator.html` | `skills/create-drum-kit/assets/creator.html` | verbatim | `d98f04678e1eb3f559f25c68dd9b3822c1020654244988bf679886d177afade7` |
| `drum-kit/references/alpha-v2.md` | `skills/create-drum-kit/references/alpha-v2.md` | verbatim | `64c66f9030766a46ed1500666cc5dedc655a7eca3d512647d25fe476c7a3f21b` |
| `drum-kit/references/drum-character-reference.md` | `skills/create-drum-kit/references/drum-character-reference.md` | verbatim | `0215bb4e06d92397718ee977f1261ae98b97881a80329b99ccabc45b6887dcf3` |
| `drum-kit/references/research-and-execution-plan.md` | `skills/create-drum-kit/references/research-and-execution-plan.md` | verbatim | `a20c5b3ea4127ef932404647bea5a16608dcadb81d8a94d2a53eaa53a5c71c73` |
| `drum-kit/references/verified-corrections.md` | `skills/create-drum-kit/references/verified-corrections.md` | verbatim | `1acec4efc45560ae637e6c55994df5253e4a45865826b2d4b5154c0d00b06911` |
| `drum-kit/scripts/dsp.py` | `skills/create-drum-kit/scripts/dsp.py` | verbatim | `474dbfc021007af30bac568da9bca513849b8bbdcee5a79a30a323ed85fd7d16` |
| `drum-kit/scripts/membranes.py` | `skills/create-drum-kit/scripts/membranes.py` | verbatim | `fd6318caab1a0bb0865d7874a362a823b849a6089cc8bf3aed747acd6c2c9fa1` |
| `drum-kit/scripts/metallic.py` | `skills/create-drum-kit/scripts/metallic.py` | verbatim | `cbccd4e6386a70eee803464ce9e4211ec5659f74683a6218eeb422457ac240db` |
| `drum-kit/scripts/serve.py` | `skills/create-drum-kit/scripts/serve.py` | verbatim | `b389cb3240a0ccc6bd159023f7fcdfa042a1edf4c3bc1fa6da247917219337fd` |
| `drum-kit/scripts/synth.py` | `skills/create-drum-kit/scripts/synth.py` | verbatim | `31f917836ca996cbc4ce7820faf078da1fbcea91ccaa8ae9d6130b5739c27b47` |
| `progress-chart/agents/openai.yaml` | `skills/rusty-progress-chart/agents/openai.yaml` | verbatim | `57d76644e11ae3dd27a0402d24e377bee22290ab26f35b8d6d1da32ca20ffc3a` |
| `progress-chart/assets/seed-snapshot.json` | `skills/rusty-progress-chart/assets/seed-snapshot.json` | verbatim | `7dd3f4adc0e0988c4292d7a9a76a9b2a8c340079a9d22432ba63d068e729848a` |
| `progress-chart/references/format.md` | `skills/rusty-progress-chart/references/format.md` | verbatim | `1d5850b682c1d9c353957d7f7d4da58ef90ff8868b5025b8678b0750c9e6a928` |
| `progress-chart/scripts/render_chart.py` | `skills/rusty-progress-chart/scripts/render_chart.py` | verbatim | `73a6c6fd02d46a1f9cdb747053688309cd888b2c829880e62e89e18c682823c8` |
| `drum-synthesis-research/GUIDE.md` | `skills/drum-synthesis-research/SKILL.md` | frontmatter removed, title added | `5cbf5855f876bd1f3df323113dc29229ef82591cdf0043c17bda271c3c4597b7` |
| `drum-synthesis-research/references/drum-character-reference.md` | `skills/drum-synthesis-research/references/drum-character-reference.md` | verbatim | `0215bb4e06d92397718ee977f1261ae98b97881a80329b99ccabc45b6887dcf3` |
| `drum-synthesis-research/references/research-and-execution-plan.md` | `skills/drum-synthesis-research/references/research-and-execution-plan.md` | verbatim | `a20c5b3ea4127ef932404647bea5a16608dcadb81d8a94d2a53eaa53a5c71c73` |
| `drum-synthesis-research/references/verified-corrections.md` | `skills/drum-synthesis-research/references/verified-corrections.md` | verbatim | `1acec4efc45560ae637e6c55994df5253e4a45865826b2d4b5154c0d00b06911` |

## Checksum verification

```bash
cd .agents/skills/rusty
sha256sum -c references/SOURCES.sha256
```

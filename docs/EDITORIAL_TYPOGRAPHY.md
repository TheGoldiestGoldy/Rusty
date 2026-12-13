# Rusty typography: 12 December 2026

Supersedes the 9 December 2026 editorial typography (Courier Prime, Archivo, IBM Plex Mono). The owner chose the "Dot Matrix" pairing for the app, website, sequencer demo and manual.

| Role | Face | Use |
|---|---|---|
| Display | Doto Black (dot matrix) | Wordmark, page and chapter headings. **26 px and up only**: below that the dots blur, so smaller headings use the label face. |
| Label and body | Familjen Grotesk Medium 500 and Bold 700 | Body copy, UI text, small headings (Bold), device names. |
| Data | Red Hat Mono Regular 400 and Medium 500 | Numbers, units, keys, code, technical labels. |

- Web body target: 17-18 px, line-height 1.55-1.65. Doto headings use `letter-spacing: 0`; negative tracking breaks the dot grid.
- Doto has no glyphs for → ± ≈ ½ ↓ ▶ ■ and similar. The browser or egui falls back to Familjen Grotesk for them.
- egui draws static fonts only, so the files in `assets/fonts/` are fixed-weight instances cut from the variable originals (Doto at weight 900 with ROND 0; Familjen Grotesk at 500 and 700; Red Hat Mono at 400 and 500). The same files are vendored in `site/fonts/`.
- All three families are SIL OFL 1.1; the licence texts sit beside the fonts and in `THIRD_PARTY_NOTICES.md`.
- `docs/explainer/` (the architecture explainer PDF) still uses the earlier fonts and has not been re-rendered.

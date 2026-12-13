# Interface fonts

Embedded into the Rusty binary by `crates/daw-ui/src/ember_grid.rs` and vendored for the website in `site/fonts/`.

| File | Family | Use | Licence |
|---|---|---|---|
| `FamiljenGrotesk-Medium.ttf` | Familjen Grotesk, static 500 instance | Interface and body text | SIL OFL 1.1, `OFL-FamiljenGrotesk.txt` |
| `FamiljenGrotesk-Bold.ttf` | Familjen Grotesk, static 700 instance | Small headings, device names (below 22 px in the app) | SIL OFL 1.1, `OFL-FamiljenGrotesk.txt` |
| `Doto-Black.ttf` | Doto, weight 900, ROND 0 | Dot-matrix display: wordmark and large headings (22 px and up in the app, 26 px and up on the web) | SIL OFL 1.1, `OFL-Doto.txt` |
| `RedHatMono-Regular.ttf`, `RedHatMono-Medium.ttf` | Red Hat Mono 400 and 500 | Numbers, units, technical labels | SIL OFL 1.1, `OFL-RedHatMono.txt` |

The static instances were cut with fontTools `instancer` from the variable fonts in the google/fonts repository on 2026-12-12 (egui 0.33 rasterises fixed-weight faces only). The licence texts come from the same repository. The fonts are not renamed and their outlines are not edited.

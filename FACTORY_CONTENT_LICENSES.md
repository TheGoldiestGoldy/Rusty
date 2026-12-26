# Factory content licence policy

This is the rule set every factory sound pack must pass before Rusty ships or installs it.
The packs themselves and their credits are listed in [`THIRD_PARTY_CONTENT.md`](THIRD_PARTY_CONTENT.md).

## Accepted licences

| Licence | SPDX id | Credit required | ShareAlike |
|---|---|---|---|
| CC0 1.0 Universal | `CC0-1.0` | No (Rusty credits contributors anyway) | No |
| Creative Commons Attribution 3.0 / 4.0 | `CC-BY-3.0`, `CC-BY-4.0` | Yes | No |
| Creative Commons Attribution-ShareAlike 3.0 / 4.0 | `CC-BY-SA-3.0`, `CC-BY-SA-4.0` | Yes | Yes |

The download list is enforced by `allowed_licenses` in `CONTENT_SOURCES.json`; the fetch tool
refuses any source whose licence is not on it.

Content already stored in this repository is separately enumerated in `repository_content` and
limited by the separate `allowed_repository_licenses` list (`CC0-1.0`, `GPL-3.0-or-later` for
project originals, `CC-BY-4.0` for jRhodes3d, and `MIT` for the mda tables). `scripts/check-license-compliance.py` fails if
a repository entry uses any other licence, and if a factory/demo audio file in a supported format
(including FLAC, AIFF, M4A, WAV, OGG and MP3), embedded instrument table or SoundFont fixture is
not covered by exactly one entry.

## Rejected

- NonCommercial (NC) or NoDerivatives (ND) terms of any kind.
- "Free for use", "royalty free", or other custom licences, and anything that asks for
  permission, payment, registration or a notification before use.
- Content whose licence is ambiguous, stated only on a third-party mirror, or differs between
  the publisher's page and the files.
- Audio inside a repository whose *software* licence (MIT, GPL, Unlicense, ...) is the only
  licence stated. A code licence is not taken to cover samples. For this reason the
  `samples/cymbals` folder of Octal Samples, derived from an Unlicense drum kit, is excluded.

## Rules the tooling follows

1. Each source is verified on its own: the fetch tool reads the licence file or archive.org
   metadata named in `license_evidence` and stops if the required text is missing or if NC/ND
   wording appears.
2. Downloads are pinned (a git commit, or a size and SHA-1 published by archive.org/GitHub),
   and every installed file gets a SHA-256 in the pack index.
3. Authorship is never removed. Each pack keeps the publisher's own licence and readme files,
   plus a generated `LICENSE` and `ATTRIBUTION.md`.
4. CC BY-SA packs are flagged `sharealike: true` and badged in the browser, so they stay
   separately identifiable.
5. Files Rusty changes (format conversion, trimming) are marked `modified: true` with a
   `processing` note in the index, as CC BY and BY-SA require. The current packs are installed
   unmodified.
6. Rusty never puts a licence on music made with these sounds. The Credits window lists the
   credit lines for the packs a project actually uses so they can be pasted into release notes.
7. Downloaded scripts and programs are never run; only audio, SFZ and text files are installed.

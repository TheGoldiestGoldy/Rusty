# Contributor rights confirmation

**Recorded:** 29 November 2026, from the project owner's own message to the cloud agent session.

## What the owner confirmed

- In the owner's words: "as far as I know, I have all of the rights to everything that I wrote here", with open-source parts as the exception. This covers the source written for the owner in this repository, including by AI agents working on their behalf.
- The exception is third-party open-source software. It keeps its own licence and copyright, and is listed in [`THIRD_PARTY_NOTICES.md`](../THIRD_PARTY_NOTICES.md) and [`THIRD_PARTY_LICENSES.txt`](../THIRD_PARTY_LICENSES.txt), generated from `Cargo.lock`.
- Rusty is to be open source, not closed code.

## Licence

On 29 November 2026 the owner chose to relicense Rusty from `MIT OR Apache-2.0` to **GPL-3.0-or-later**:

- `LICENSE` holds the unmodified GNU GPL version 3 text; `LICENSE-MIT` and `LICENSE-APACHE` were removed.
- `license = "GPL-3.0-or-later"` in the workspace `Cargo.toml` applies to every crate.
- The installer ships `LICENSE` with each build, and the generated notices say GPL-3.0-or-later.

**Why GPL-3.0-or-later.** It keeps Rusty open: anyone who distributes a changed version must publish its source under the same terms. It also allows GPL-3.0 code and samples to be imported later, such as the Lost N' Found / mda piano that was kept out for licence reasons (see [`LNF1.md`](LNF1.md)). "Or later" lets the project move to a future GPL version without asking every contributor again.

**Compatibility.** No dependency required the change, and none blocks it. A scan of the current locked dependency graph found the permissive licences (MIT, Apache-2.0, BSD, ISC, Zlib, Unicode-3.0, Unlicense), MPL-2.0 (Symphonia) and the SIL OFL 1.1 fonts, all compatible with GPL-3.0. The embedded egui default-font set also carries Ubuntu Light under `Ubuntu-font-1.0`; that is recorded as a scoped `OWNER REVIEW REQUIRED` exception in [`LICENSING_COMPLIANCE.md`](LICENSING_COMPLIANCE.md), not added to the general allowlist. GPL-2.0-only code still cannot be combined with Rusty.

The owner is the only rights holder named for the project's own code, so the change needed no other consent. This is an engineering note, not a legal opinion.

## What this closes

This closes the "confirm contributor rights" item of Beta 1 gate 9 in [`BETA1_RELEASE_DECISION.md`](BETA1_RELEASE_DECISION.md) and pre-publication gate 1 in [`LEGAL_REVIEW.md`](LEGAL_REVIEW.md). These are engineering notes, not a legal opinion.

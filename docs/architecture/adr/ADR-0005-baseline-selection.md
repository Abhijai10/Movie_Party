# ADR-0005: Integration baseline for the post-RC development cycle

Date: 2026-12-09 · Status: Accepted · Batch: M0A

## Context

The repository has one meaningful fork point. `origin/main` (`0af3c54`, the RC
evidence record) is the published baseline; `codex/integrated-youtube-player`
(`12efab6`) carries six commits dated 2026-10-27/28 that `main` does not have:

1. `eb5033c` Bundle fix: name the app binary so Tauri stops shipping the companion host.
2. `7e456b5` Bundle fix: give the companion host its own crate so Tauri bundles the app.
3. `14c5a78` Companion security: decode the pairing key as base64url (the
   Critical `InvalidCharacterError` fix) and sign the payload — protocol v2
   with per-kind MAC vector, strict frame gating, version negotiation.
4. `2b9be4b` Network/media hardening: gate room events on authentication
   (was: any handshake-completing peer received the stream), strict watermark
   enforcement, fingerprint pinning, peer cap 1, bounded media paths.
5. `c2d7a7b` Clippy gate fix + the audit remediation record
   (`docs/AUDIT_REMEDIATION_2026-10-28.md`, findings 1–23).
6. `12efab6` Media runtime built with network protocols — without it guests
   rendered black because ffmpeg could not read the HTTP range stream.

Measured with `git rev-list --left-right --count origin/main...codex/integrated-youtube-player`
→ `0  6`: **the codex branch is a strict superset of `main`**. No commit on
`main` is missing from it; nothing was rewritten.

Every other local branch is *behind* `main` by 35–210 commits and ahead by 0,
except `archive/freebuff-pre-canonical` (`2f1520f`), whose single unique commit
only drafts early versions of `m3_integration.rs`/`m3_m4_e2e.rs` — the modern
versions on the baseline are ~10× larger and were the ones executed in the
2026-10/12 test runs. Nothing on any archived branch is missing from the
baseline (verified by `git diff` of the overlapping paths).

## Decision

`integration/m0a-baseline` is created at `12efab6` (tip of
`codex/integrated-youtube-player`) and is the single development baseline for
M0 and all following milestones. `main` stays untouched until the two-device
validation milestone (M2 evidence) succeeds, at which point the baseline is
fast-forwarded or merged into `main` by explicit instruction.

## Consequences

- **No functionality is lost:** the baseline contains every commit of `main`
  plus the six security/protocol/playback fixes. `git diff origin/main..baseline`
  shows only additive hardening plus the test/workflow changes above.
- **Historical branches are preserved, not merged.** They remain readable;
  nothing is deleted; nothing obsolete is merged in.
- **The user's uncommitted work travels with the working tree** on the new
  branch (10 modified files, 3 untracked fixtures) — untouched, uncommitted,
  preserved.
- **Risk accepted:** the six commits, while fully tested (763 unit + 99
  integration tests green on this machine, 2026-12-09), have never run on two
  physical devices; that proof is exactly what M2 exists to deliver.

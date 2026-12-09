# M0A — Repository Reconciliation and Master Implementation Plan

Date: 2026-12-09 (IST). Branch created: `integration/m0a-baseline` at `12efab6`.
No source code was changed in this batch; no commit was created; nothing was
pushed; no branch was deleted or rewritten.

## 1. Starting state

| Item | Value |
|---|---|
| Working branch | `codex/integrated-youtube-player` |
| HEAD | `12efab6d2f68984d0662e6148760282a075ec7c7` (2026-10-28) |
| `origin/main` | `0af3c54` "Record the RC artifacts, their checksums, and the green CI run" |
| Divergence | `origin/main...codex/integrated-youtube-player` = **0 behind / 6 ahead** |
| Tags | none on any commit in this network |
| Working tree | 10 modified files, 3 untracked fixtures (user work, preserved) |
| Version | 0.9.9 in `package.json`, `src-tauri/Cargo.toml`, `src-tauri/tauri.conf.json` |

## 2. Branches surveyed

| Branch | Position vs `origin/main` | Content verdict |
|---|---|---|
| `origin/main` | base | RC record; fully contained in the baseline |
| `codex/integrated-youtube-player` | +6 / −0 | strict superset; **selected** |
| `archive/freebuff-pre-canonical` (`2f1520f`) | +1 / −210 | only drafts of `m3_integration.rs` / `m3_m4_e2e.rs` (38/161 lines vs 410/401 on baseline) — nothing to recover |
| `batch*`, `wip-*`, `m2-*` (all others) | 0 ahead | entirely inside `main`'s history |

`git rev-list --left-right --count` was used for every row; `git diff` confirmed
the archive branch's overlapping files are strict ancestor drafts.

## 3. The six ahead commits — what each carries

`git log --stat origin/main..12efab6`:

- `eb5033c` bundle: name the app binary so Tauri stops shipping the companion host
- `7e456b5` bundle: give the companion host its own crate
- `14c5a78` companion: pairing key as base64url (Critical) + signed payload / protocol v2
- `2b9be4b` network/media: gate room events on auth (Critical/High), strict watermark, bounded media paths
- `c2d7a7b` clippy gate fix + `docs/AUDIT_REMEDIATION_2026-10-28.md` (findings 1–23)
- `12efab6` media runtime built with network protocols (fixes black-screen guest playback)

Regression risk carried by these commits: the protocol v2 change breaks any
pre-v2 extension/host pair (handled by version negotiation + tests); the
naming/crate moves change bundle layout (verified by release build in CI, not
locally exercised as a bundle).

## 4. GitHub Actions

Not queryable in this batch: `gh` has no token (`GH_TOKEN` unset) and the
workspace's GitHub connection is not active → recorded as MP-024. The last
recorded CI evidence is run `35508509335` @ `ac0f721` (2026-10): green on macOS
(573 passed) and Windows (564 passed), analysed in
`FINAL_MAIN_RECONCILIATION_AND_RC_BUILD_REPORT.md` §8.1.

## 5. Deliverables created (all new files, none edited in place)

- `docs/tracking/README.md` — index and working rules
- `docs/tracking/MASTER_ROADMAP.md` — M0–M11 ladder, critical path, baseline justification
- `docs/tracking/ISSUE_REGISTER.md` — MP-001…MP-048 (open, product decisions, blocked, fixed)
- `docs/tracking/FEATURE_COMPLETENESS_MATRIX.md`
- `docs/tracking/COMPATIBILITY_MATRIX.md`
- `docs/tracking/PHYSICAL_VALIDATION_MATRIX.md`
- `docs/architecture/adr/ADR-0005-baseline-selection.md`
- this report

Contradictions reconciled: the root `BATCH*_REPORT.md` and RC reports conflict
on test totals (845 → 862) and on "release ready" claims; the tracker now
records current totals and moves historical numbers behind dated evidence links
instead of repeating them as current.

## 6. Baseline verification (run 2026-12-09 on `integration/m0a-baseline`)

| Check | Result |
|---|---|
| `npx vitest run` | 477 passed / 44 files, exit 0 |
| `npx tsc --noEmit` | exit 0 |
| `npx eslint . --max-warnings=0` | exit 0 |
| `cargo test --lib -- --test-threads=1` | 763 ran: 758 passed, 5 ignored, 0 failed, exit 0 |
| integration binaries (same day, same tree) | 99 passed across 16 binaries |
| `cargo build --release` (same tree) | exit 0, 15 MB arm64 binary |
| relative-link check, docs/ | 0 missing |

Known red (tracked): `prettier --check .` (81 files, MP-007); one absolute
`file:///` link in a historical root report (MP-006).

## 7. Remaining blockers

MP-020 two-device validation · MP-021 provider accounts · MP-022 30 onboarding
rows · MP-023 10 Mbps certification · MP-024 CI evidence refresh · MP-014
signing/notarization/updater decision.

## 8. Verdict

Baseline established and justified; every known issue carries an id, severity,
evidence and acceptance test. Next batch must start from `integration/m0a-baseline`.

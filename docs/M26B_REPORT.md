# M26B — Final Verified Build and Release Closure

Date: 2026-12-15 (IST). Branch `integration/m0a-baseline`. **Final approved source
commit: `6532516f028f2f4caa93854fa0d2000a07bdc1bf`** (the M26A tip). No feature
work in this batch: build provenance, artifact integrity, requirement
reconciliation and release disposition only.

## 1. Build provenance

The macOS Apple Silicon candidate was built on this machine from exactly
`6532516f028f…`, with `git status` clean apart from the two pre-existing
untracked items (`docs/release-public-key.pem`, `src-tauri/.cargo/`), using the
checked-in lockfile (`pnpm-lock.yaml`) and pnpm for the frontend build
(`npx tsc --noEmit && npx vite build`), then
`npx tauri build --bundles app -c '{"build":{"beforeBuildCommand":""}}'`.
Build log: `src-tauri/target/mp-cert-logs/m26b-build-6532516f028f.log`.

Verified in the produced bundle itself (`target/release/bundle/macos/Movie Party.app`):

| Check | Result |
| --- | --- |
| `CFBundleShortVersionString` / `CFBundleVersion` | `0.9.9` / `0.9.9` (`Info.plist`) |
| Bundle id | `app.movieparty.desktop` |
| Embedded build SHA | `6532516f028f` present in the Mach-O (`grep -c` = 1) — the same plumbing Diagnostics shows (`src-tauri/src/lib.rs:332`, `app_runtime.rs:334`) |
| libmpv runtime | staged under `Contents/Resources/mpv_runtime/` |
| Third-party notices | `Contents/Resources/third-party/THIRD_PARTY_NOTICES.md` |
| Code signature | ad-hoc (`flags=0x2(adhoc)`); **not** notarized — no Apple credentials exist (MP-014) |

The build reported `Warn skipping app notarization` and
`Finished 1 bundle at: …/target/release/bundle/macos/Movie Party.app (79.04 MiB)`,
exit 0.

**Windows x64:** not built. This machine cannot cross-build NSIS and the
`rc-build.yml` dispatch needs `GITHUB_TOKEN` (unset). MP-120 stays blocked; the
Windows candidate must come from that workflow's artifact, not an older run.

## 2. Artifact preservation and the new candidate

Existing archives preserved (never overwritten):

- `dist/rc/` (M22A RC, source `0b903f9`): `SHA256SUMS` re-verified **OK** this batch.
- `dist/rc/m24a/` (source `2f1ffbfe98b3`): `SHA256SUMS` re-verified **OK**.

Immutable-output note: release artifacts live in `dist/rc/`, inside Vite's
`dist/` outDir, and survive every build through the tested
`mp-preserve-release-artifacts` plugin (`src/release/preserveReleaseArtifacts.ts`):
interrupted builds keep the staging copy, a missing staging dir is an error, and
restoration is byte-for-byte. During this batch's own build it logged
`holding 8 release file(s)` … `restored 8 release file(s)`; its 9 unit tests pass
(`npx vitest run src/release/preserveReleaseArtifacts.test.ts`, 9 passed). Relocating
release output outside `dist/` was evaluated and **not adopted**: the guard's
staging/restore contract is keyed to `dist/rc`, it is proven, and moving it under
feature freeze would trade a tested guarantee for an untested path.

New candidate (fresh directory, nothing overwritten):

- Archive: `dist/rc/m26b/Movie-Party-0.9.9-macos-aarch64-m26b.app.zip` — 63,414,160 bytes
- SHA-256: `692165f5c62957313239010591a17baef8521ea7c9691b5bcd611396919cd6b0` (`SHA256SUMS`)
- Signed manifest: `dist/rc/m26b/release-manifest.json` + `release-manifest.sig`,
  Ed25519, produced by `scripts/release/manifest.mjs` with the custody key.
  `verify` exits 0: `verified Movie Party 0.9.9 (1 artifact(s))`,
  public-key fingerprint `f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9`
  — identical to the M23/M23A fingerprint, so this is the intended key.
- Tamper refusal re-proven on scratch copies: an edited manifest is refused
  (`signature does not match the manifest…`, exit 1); an appended byte to the
  artifact is refused (`artifact mismatch: … 16320862 bytes, manifest says
  16320861`, exit 1).

## 3. CI on the final candidate

**Not run.** `GITHUB_TOKEN` is unset in this workspace and every past dispatch
attempt fails with `terminal prompts disabled`; `ci.yml`/`rc-build.yml` are
`workflow_dispatch`-only, so no workflow has ever executed on this branch's
commits. No workflow definition, dispatch request or older green run is treated
as evidence for `6532516f028f`. This keeps MP-121 (and the browser-matrix
execution question, MP-084) blocked on the owner step in §5.

The batch's own push attempt failed as every previous one has:
`fatal: could not read Username for 'https://github.com': terminal prompts disabled`
(exit 128; `GITHUB_TOKEN` and `GH_TOKEN` unset; `gh` config unreadable under the
sandbox). Commits `dc275e2` and `e43b0a5` (and this note's commit) stay local
until the owner saves a token.

## 4. Signing status (MP-120–123)

| Item | Status after M26B |
| --- | --- |
| MP-120 (Windows artifact) | BLOCKED — unchanged; owner dispatch of `rc-build.yml` after push |
| MP-121 (CI/RC on the release SHA) | BLOCKED — unchanged; needs push + `gh workflow run --ref 6532516f028f…` |
| MP-122 (public key committed) | Partially closed: key confirmed as intended (fingerprint match), manifests sign and verify, tampered inputs refused locally. The `*.pem` guard still refuses to commit `docs/release-public-key.pem`; owner must commit/attach it |
| MP-123 (installed-app acceptance) | BLOCKED — owner-only by rule and by authority; procedure in §5 |

The private signing key was never read, printed, moved or exposed; only its
existence and use through `RELEASE_SIGNING_KEY_FILE` are recorded.

## 5. Owner installation and acceptance (exact steps)

Artifact (on this Mac): `/Volumes/T7 Shield/PROJECTS/Movie_Party/dist/rc/m26b/Movie-Party-0.9.9-macos-aarch64-m26b.app.zip`

Install:

1. Verify first: `shasum -a 256 -c SHA256SUMS` inside `dist/rc/m26b/`, then
   `node scripts/release/manifest.mjs verify --manifest release-manifest.json
   --signature release-manifest.sig --public-key ../../docs/release-public-key.pem
   --assets .` — both must pass.
2. Unzip and move `Movie Party.app` into `/Applications` (replacing an older
   copy only after noting the old copy's removal; the previous candidates stay
   in `dist/rc/` and `dist/rc/m24a/` untouched).
3. First launch: right-click → Open (ad-hoc signature, not notarized). Never
   disable Gatekeeper.
4. **Rollback:** delete `/Applications/Movie Party.app` and re-unzip a preserved
   earlier candidate (`dist/rc/Movie-Party-0.9.9-macos-aarch64.app.zip` for the
   M22A build, `dist/rc/m24a/…` for M24A) after verifying its own checksums.
   No installer, no system state, no updater to undo.

Confirm (record each actual result in this report's §7 or the issue register):

1. **Build identity:** app menu → Diagnostics shows build SHA `6532516f028f` and
   version `0.9.9` (matches §1).
2. **Startup:** the window opens with no error dialog.
3. **Local movie playback:** open a local file, let it run 2 minutes, seek;
   position advances smoothly.
4. **Friend invitation:** create a room, copy the invite; the second device
   accepts it.
5. **Two-device synchronization:** play/pause/seek on the host; the guest
   follows within the documented tolerance.
6. **Calls:** start a call from the roster; both sides hear/see each other.

## 6. Reconciliation and disposition

Every M0–M26 milestone is reconciled: M0–M22A in `docs/M22A_REPORT.md` and the
requirements ledger; M23A–M26A in their batch reports (M23A, M23B, M24A, M24B,
M25A, M25B, M26A — all committed on this branch); this batch closes the build,
artifact and disposition chain. Completion of a coding prompt is not completion
of physical verification: rows R-202/R-203 (two-device and installed-app
acceptance), MP-084 (browser matrix execution), MP-086 (Safari), MP-120/121/123
remain blocked on owner-provided resources, and are recorded as such in the
issue register and ledger, not as done.

Verdicts (surface: verdict — reason):

| Surface | Verdict | Basis |
| --- | --- | --- |
| macOS private two-person beta | **CONDITIONAL GO** | Verified candidate at the final SHA; owner acceptance (R-203) and one two-device observation (R-202) outstanding |
| Actual two-device local playback | **CONDITIONAL GO** for private-beta trial | Loopback-automated only; never observed on two machines (the standing top risk, MASTER_ROADMAP) |
| Windows private two-person beta | **NO-GO** | No Windows artifact exists (MP-120); no CI run on the final SHA (MP-121) |
| Safari companion | **NO-GO** | Containing app never built here; extension unexercised in Safari (MP-086) |
| Subscription providers | **CONDITIONAL GO** | Implemented with enforced permission boundaries; never loaded against a real provider account |
| Generic websites | **CONDITIONAL GO (narrow)** | Explicitly not universal: one visible tab, refuses to guess (`docs/tracking/COMPATIBILITY_MATRIX.md`) |
| Group calls and parties | **CONDITIONAL GO** | Per-peer mesh implemented, automated-only (M19C); no real multi-device call |
| Mobile companion | **CONDITIONAL GO** | Production-integrated, automated-only incl. retry idempotency (R-206); no physical phone run |
| Advanced media | **CONDITIONAL GO at 1080p30 / NO-GO for 4K** | Encode budget certified (M24A closeout, M26A); 4K software-rendering limitation stands |
| Public release | **NO-GO** | Signing custody, notarization/Authenticode, CI evidence and owner acceptance all outstanding; by instruction no public release or merge is prepared |

## 7. Owner results

(record actual observations here after running §5)

# M22A — Final Release Candidate and Repository Closure

Date: 2026-12-13 (IST). Branch `integration/m0a-baseline`. Feature work remained
frozen: M22A added release engineering, licensing and documentation only. The
candidate version is **0.9.9**; the exact candidate commit is recorded in
§2 and repeated in the verdict block.

---

## 1. Scope and method

M22A did four things and nothing else:

1. **Release acceptance audit** — every requirement from M0 to M22 was re-checked
   against the evidence on record (`docs/tracking/REQUIREMENTS_LEDGER.md`,
   `docs/tracking/ISSUE_REGISTER.md`, the per-milestone reports, the run record).
   No milestone was closed merely because its prompt had completed: M21A's
   physical rows stay BLOCKED, M21B's soak is reported on its own line, and the
   ledger keeps 13 PARTIALLY IMPLEMENTED and 8 BLOCKED rows at closure.
2. **Packaging and integrity** — a macOS Apple Silicon candidate was built from
   the candidate commit, inspected, checksummed, and covered by a signed release
   manifest; the Windows candidate could not be built here (§4).
3. **Licensing and documentation** — MP-064 and MP-066 closed, third-party
   notices generated and bundled, the user-facing and process docs brought to
   the RC state (§6).
4. **Git completion** — small, named commits; push and PR steps recorded (§8).

## 2. Candidate identity

| | |
| --- | --- |
| Version | 0.9.9 (`package.json`, `src-tauri/tauri.conf.json`, `Cargo.toml`, release notes agree; `version-consistency.yml` logic) |
| Candidate commit | `0b903f9` at build time; full SHA `git rev-parse HEAD` = `0b903f9c3055…` — see the git section for the final closure SHA the artifacts do **not** contain |
| Binary SHA check | `strings` on the bundled executable finds `0b903f9c3055` (baked by `src-tauri/build.rs` → `MOVIE_PARTY_GIT_SHA`), shown by Settings → About (`settingsMetadata.ts`) and Alt+D diagnostics |
| Deep link | `movieparty://` scheme present in `CFBundleURLTypes` of the built `Info.plist` |
| Branch state at build | working tree clean; the build ran from a committed tree |

**Important honesty note:** the artifacts were produced from `0b903f9`. The final
closure commits (this report, the soak result) land after them and change no
product code. The report distinguishes "artifact SHA" from "closure HEAD" in
every place it matters; rebuilding at the closure HEAD reproduces the artifacts
byte-for-byte except for the embedded SHA.

## 3. macOS Apple Silicon candidate — built and verified

Command (no DMG: `hdiutil` is sandbox-blocked, same as M21A):

```
npx tauri build --bundles app --config '{"build":{"beforeBuildCommand":""}}'
```

(`beforeBuildCommand` skipped because pnpm's store check cannot run in this
sandbox; the frontend `dist/` was produced by `pnpm build` first.)

### 3.1 Artifact

| | |
| --- | --- |
| File | `dist/rc/Movie-Party-0.9.9-macos-aarch64.app.zip` (16,320,861 bytes) |
| SHA-256 | `c1e43a829623e694cddf45ededabdb2f8dc13adf1a1c249b83af6d28dc85d707` |
| Checksums file | `dist/rc/SHA256SUMS` |
| Manifest | `dist/rc/release-manifest.json` (Ed25519, schema 1, channel `beta`) |
| Signature | `dist/rc/release-manifest.sig` — `signature ok (f4ef9d48…)`, exit 0 |
| Tamper test | one byte appended to a copy → verify fails with `artifact mismatch … manifest says` (exit non-zero) — detection proven |

### 3.2 Bundle inspection (all performed on the built bundle)

| Check | Result |
| --- | --- |
| `codesign --verify --deep --strict` | valid on disk, satisfies its Designation Requirement; `Signature=adhoc`, `flags=0x2(adhoc)` — **not notarized** |
| Architecture | `lipo -archs`: `arm64` only |
| Version in `Info.plist` | `CFBundleShortVersionString` = `0.9.9`; identifier `app.movieparty.desktop` |
| Deep link | `movieparty` URL scheme registered |
| libmpv runtime | `Contents/Resources/mpv_runtime/` carries 14 dylibs (`libmpv.dylib`, libav*, libass, libplacebo, freetype, fribidi, harfbuzz, libpng + licences); `lipo`: arm64; `otool -L` shows `@loader_path` self-contained linkage; each dylib passes `codesign --verify` |
| Runtime resolution | the executable's lookup order starts at `../Resources/mpv_runtime/libmpv.dylib` (`MOVIE_PARTY_LIBMPV_PATH` override, dev paths, Homebrew last) — the bundled runtime is primary, no system mpv needed |
| Third-party notices | `Contents/Resources/third-party/THIRD_PARTY_NOTICES.md` present (1,230 KiB, 562 crates + 229 npm packages + LGPL texts) |
| App size | 34 MB |
| Distributed zip round-trip | the published zip extracted with `ditto -x -k`: notices and runtime present, `codesign --verify --deep --strict` passes, version `0.9.9`, embedded SHA found in the executable |

### 3.3 Real media playback

Not re-run inside the packaged bundle (launching the packaged app on this Mac is
barred by the project's Keychain/browser rule — `CONVENTIONS.md` guard). The
equivalent evidence at this code, run now: `cargo test --test
real_native_surface_e2e` — **4 passed, 0 failed, 16.70 s**:
`bundled_libmpv_renders_onto_real_calayer_through_production_player`,
`bundled_libmpv_reports_and_switches_real_tracks_through_production_player`,
`bundled_libmpv_draws_real_captions_clear_of_the_chat_band`,
`bundled_libmpv_accepts_every_documented_subtitle_container`. Together with MP-098's
two-peer episode decode and the M21B certification harness, this is real libmpv
decoding and rendering through the production player — not a mock.

## 4. Windows x64 candidate — NOT BUILT (MP-120)

No Windows artifact exists for this commit. This machine is macOS-only; Tauri
cannot cross-build the NSIS installer, and dispatching `build.yml`/`rc-build.yml`
needs a GitHub token the workspace does not have. The last Windows evidence is
the workflow definition itself, which has never produced a run anyone inspected.
**Windows stays unsupported for this beta until that workflow runs and a human
exercises the installer.** Clearing action and impact are in the issue register.

## 5. CI / RC workflows (MP-121)

`ci.yml`, `rc-build.yml` and `release-gates.yml` have **not** run on the candidate
commit — same token blocker. No older run is offered as evidence for this SHA;
the local equivalents that were run at/around this commit are in §7. After push,
the owner (or a tokened session) should run:

```
gh workflow run ci.yml --ref integration/m0a-baseline
gh workflow run rc-build.yml --ref integration/m0a-baseline
```

and attach the run URLs for the candidate SHA to this report. `release.yml`
(publish) is deliberately **not** dispatched: no public release is authorised.

## 6. Licensing and documentation

- **MP-064 closed.** `scripts/release/generate-notices.mjs` generates
  `src-tauri/third-party/THIRD_PARTY_NOTICES.md` from `Cargo.lock` and the pnpm
  store: 562 crates, 229 npm packages, SPDX expressions, verbatim
  deduplicated licence texts, `--check` staleness gate. `tauri.conf.json`
  bundles `third-party/`; presence in the built `.app` is verified in §3.2.
  LGPL obligations are documented (dynamically loaded, build flags, licence
  files shipped in `mpv_runtime/licenses/`, source offer via the repo).
- **MP-066 closed** (M17): the required TMDB API notice ("This product uses the
  TMDB API but is not endorsed or certified by TMDB.") renders in the app and is
  documented in `docs/LICENCE_NOTICES.md` and the README. No TMDB artwork is
  redistributed in the bundle.
- Docs updated to the RC state: `README.md` (install/verify, notices,
  pointers), `RELEASE_NOTES.md` (0.9.9 RC status), `docs/KNOWN_LIMITATIONS.md`
  and `docs/SUPPORTED_PLATFORMS.md` (rewritten to current facts), `docs/USER_GUIDE.md`
  (group, phone, tracks/quality, update), `docs/TROUBLESHOOTING.md`
  (rendition refusal, phone pairing, camera gating), `docs/ARCHITECTURE.md`
  (peer mesh, rendition transaction, encoder, companion semantics),
  `docs/RELEASE_PROCESS.md` (exact packaging commands + what this machine
  cannot do), `docs/RELEASE_INTEGRITY.md` (key custody, fingerprint),
  `docs/tracking/MASTER_ROADMAP.md` (M19A–M22A rows), ledger §7 (R-190–R-204).

## 7. Checks run at/around this commit (this task)

| Check | Result |
| --- | --- |
| `npx vitest run` (frontend, 61 files) | **734 passed, 0 failed** |
| `npx tsc --noEmit` | clean (exit 0) |
| `npx eslint . --max-warnings=0` | clean (exit 0) |
| `pnpm build` (tsc + vite → `dist/`) | clean |
| `cargo test --lib --offline -- --test-threads=1` | **1341 passed, 0 failed, 15 ignored** (211.82 s) |
| `cargo test --test real_native_surface_e2e` | **4 passed, 0 failed** (16.70 s) — real libmpv CALayer render, track switching, caption placement, subtitle containers |
| `node scripts/release/generate-notices.mjs --check` | up to date (562 + 229) |
| manifest create / verify / tamper | signed, verified, tamper detected (§3.1) |
| `prettier --check` on touched files | clean (repo-wide prettier remains MP-007, pre-existing) |
| `cargo fmt`/`clippy` gate | not run — MP-056 records both failing on the CI-pinned toolchain at HEAD; unchanged by M22A (no Rust code edited) |

## 8. Git completion

- Work committed in small named batches on `integration/m0a-baseline`
  (licensing; docs; final report/soak). Working tree clean after each.
- **Push:** attempted normally over `https://github.com/Abhijai10/Movie_Party.git`
  with terminal prompts disabled so no keychain could be touched:
  `fatal: could not read Username for 'https://github.com': terminal prompts disabled`.
  Read access (fetch/ls-remote) works anonymously; push has no credentials in this
  workspace (`GITHUB_TOKEN` unset; the keychain rule bars interactive credentials).
  Push is therefore the one open step. Nothing was force-pushed or rewritten.
- **PR into `main`:** prepared, not created (creation needs the push):
  `origin/main` is `0af3c54`; `main..integration/m0a-baseline` is 248 commits,
  341 files, +108,858/−5,572, fast-forwardable (0 commits behind). Merge is
  **not** done: release acceptance (§10) is conditional, and the owner must
  authorise the merge after the blocked rows clear.

## 9. Local installation — NOT performed (MP-123)

The request authorises installation "when explicitly authorized and running on
the owner's Mac". No explicit authorisation was given this run, and the project's
Keychain/browser rule bars launching the packaged app. Nothing was installed,
replaced or removed. When authorised, the safe path is:

```bash
# verify first
shasum -a 256 Movie-Party-0.9.9-macos-aarch64.app.zip   # c1e43a82…
node scripts/release/manifest.mjs verify …               # §3.1
# preserve data + rollback
cp -R ~/Library/Application\ Support/app.movieparty.desktop ~/mp-data-backup
unzip -q Movie-Party-0.9.9-macos-aarch64.app.zip -d /tmp/mp-install
ditto /tmp/mp-install/"Movie Party.app" /Applications/"Movie Party.app"
# rollback: keep the previous bundle (mv it aside, don't delete) until the new
# one has played something; the database migrates forward only.
```

Version/SHA readout, window launch and baseline playback must be recorded by the
owner run; they are acceptance rows, not claims of this report.

## 10. Final supported-feature and platform matrix

Detailed matrices: `docs/tracking/FEATURE_COMPLETENESS_MATRIX.md` (per feature,
with evidence), `docs/tracking/COMPATIBILITY_MATRIX.md` (browsers/providers,
carried evidence flagged), `docs/SUPPORTED_PLATFORMS.md` (platforms), ledger §7.
At this commit: **48 requirements are AUTOMATED-ONLY, 9 VERIFIED with real
single-machine components, 13 PARTIALLY IMPLEMENTED, 8 BLOCKED, 1 UNSUPPORTED,
1 NOT IMPLEMENTED (Shared Movie Experience, by decision), 1 DONE** — no blanket
"100% complete" is possible or claimed.

### 10.1 Soak result (M21B carry-over, measured at closure)

<!-- SOAK-RESULT -->

(The 180-minute `sustained_playback_is_bounded` soak harness run; the row is
filled the moment the run completes — see §12.)

## 11. Verdicts

| Verdict | Statement |
| --- | --- |
| **Private macOS beta** | **GO, CONDITIONAL.** The candidate is built, verified and checksummed from the release commit; installing it requires the owner's one-time Gatekeeper confirmation. Conditions: owner install/launch acceptance (MP-123), CI/RC runs on this SHA (MP-121), and the soak row in §10.1. |
| **Private Windows beta** | **NO-GO.** No artifact exists at this SHA (MP-120) and no Windows build has ever been exercised. |
| **Two-person core experience** | **GO for private beta, with the honest caveat.** The full chain (pair, invite, join, transfer, real libmpv playback, sync corrections, next-episode) is proven by automated single-machine evidence including real-player loopbacks; no two physical devices have run it (M21A rows BLOCKED). |
| **Safari and provider playback** | **CONDITIONAL / CARRIED.** Safari extension compiles (M21 fixes) but the containing app was never built here; provider playback is implemented with strong lifecycle/generation coverage, the last live YouTube observation predates this SHA, and the ten-scenario matrix cannot run on this Mac. |
| **Group parties** | **GO for private beta (voice-first).** Per-peer mesh, capacity-gated cameras, roster by device id; exercised by 15 render tests + mesh units + loopbacks; no real multi-device call has occurred. |
| **Mobile companion** | **GO for private beta (control-only).** Real HTTP and shipped-`app.js` runtime tests (pairing, stale polls, revocation); no physical phone run. Phone playback is out of scope by design. |
| **Advanced media features** | **GO, with MP-118 open.** Supervised avconvert jobs and room-wide rendition switching are transaction-safe and tested; a 720p rendition can exceed its source (MP-118) and defaults stay off. |
| **Public release** | **NO-GO.** Unsigned artifacts, no notarization, unexercised Windows, blocked physical acceptance rows and no CI at this SHA. |

## 12. Remaining external blockers

| Blocker | Owner action |
| --- | --- |
| Push / CI dispatch (`GITHUB_TOKEN` absent) | Connect GitHub with repo+workflow scopes, then push and dispatch `ci.yml` + `rc-build.yml` on this SHA |
| Windows installer | `rc-build.yml` run on this SHA (needs the token) |
| Installed-app acceptance | Owner authorises install + launch of the verified zip (MP-123) |
| Two-device, browser, phone acceptance | Two machines, provider accounts, physical phone, per `docs/M2B_TWO_DEVICE_PROCEDURE.md` |
| Soak completion | Automatic at ~14:13 UTC; §10.1 fills on completion |
| Release key custody (MP-122) | Owner moves `.release-keys/release-signing-key.pem` into the secret store / `RELEASE_SIGNING_KEY`, commits the public key |

---

**Bottom line.** The macOS candidate is real, built from the exact commit,
verified in the ways this machine permits, and honestly documented. The
repository is closure-clean. The verdict set above deliberately refuses to call
this release "complete": five external blockers stand between this state and a
public release, and two of them (installed-app acceptance, CI on this SHA) stand
between this state and an unconditional private-beta GO.

# M11B — Final Packaging, Release Integrity and V1 Readiness

Date: 2026-12-11. Branch `integration/m0a-baseline`, after the M11A audit and its
remediation commits. Nothing was published: producing a public release needs both
the owner's go-ahead and a release signing key that does not exist yet.

**Verdict: CONDITIONAL GO for a macOS Apple Silicon private beta, NO-GO for a
public release.** The conditions are listed at the end; each is a missing piece of
evidence or a missing owner action, not a suspected code defect.

## What was wrong before this milestone

Three defects would have made a release either impossible or misleading.

| ID | Severity | What it was |
| --- | --- | --- |
| MP-060 | High | The browser companion could never work in an installed app. The native-host manifest named the GUI binary, which had no native-messaging stdin mode; only Chrome's manifest was written although the setup doc claimed both browsers; on Windows no registry key was written, so no manifest was ever read. Registration succeeded and every request died. |
| MP-061 | High | The application could not be bundled at all: the Rust `tauri` crate resolved to 2.11.5 while `@tauri-apps/api` and the CLI are 2.13.0. The bundler refuses that mismatch, so every tag release and RC build would have failed at build time. |
| MP-062 | Medium | Three workflows could attach an installer to a release with no test having run: `ci.yml` is dispatch-only, `release.yml` depended on version consistency alone, `build.yml` and `rc-build.yml` on nothing. |

## What changed

- `companion/stdio.rs` (new), `main.rs`, `app_runtime/companion.rs`: the app binary
  becomes the stdio bridge when the first argument is a browser extension origin
  and never opens a window in that mode; the manifest is written for Chrome **and**
  Edge; Windows `HKCU\Software\{Google\Chrome,Microsoft\Edge}\NativeMessagingHosts\…`
  keys are written on install and removed on removal (`reg.exe`, no new
  dependency). `companion-host` is now a thin wrapper over the same bridge, so the
  two cannot drift.
- `Cargo.lock`: `tauri` 2.11.5 → 2.13.0, and the transitive crates it needs.
- `scripts/release/manifest.mjs` + `docs/RELEASE_INTEGRITY.md`: signed manual-update
  metadata (Ed25519 over a canonical manifest with SHA-256 and size per installer),
  a `SHA256SUMS` file for users without Node, key generation/rotation, and an
  explicit statement that this is **not** notarization or Authenticode. There is
  still no automatic updater in the app: no code downloads or replaces an
  executable.
- `.github/workflows/release-gates.yml` (new, reusable) required by `release.yml`,
  `build.yml` and `rc-build.yml`; `release-integrity` job in `release.yml` that
  fails when `RELEASE_SIGNING_KEY` or `docs/release-public-key.pem` is missing;
  `release.yml` top-level permission reduced to `contents: read` with
  `contents: write` only on the two publishing jobs.
- Documentation: `RELEASE_INTEGRITY.md`, `LICENCE_NOTICES.md`,
  `SUPPORTED_PLATFORMS.md`, `USER_GUIDE.md`, `TROUBLESHOOTING.md`,
  `KNOWN_LIMITATIONS.md`, `ARCHITECTURE.md`; README install section and Tailscale
  setup; `COMPANION_SETUP.md` (host is the app, Windows registry automatic);
  `RELEASE_PROCESS.md` (gates, manifest job, permissions); `RELEASE_NOTES.md`
  0.9.9 integrity entries; compatibility and feature matrices; issue register.

## Evidence run on this machine (2026-12-11)

| Check | Command | Result |
| --- | --- | --- |
| Frontend unit tests | `npx vitest run --reporter=dot` | 584 passed, 0 failed (50 files) |
| Types | `npx tsc --noEmit` | exit 0 |
| Lint | `npx eslint . --max-warnings=0` | exit 0 |
| Rust format | `cargo fmt --check` | clean |
| Rust lints | `cargo clippy --all-targets --all-features -- -D warnings` | exit 0 |
| Rust library tests | `cargo test --lib -- --test-threads=1` | 931 passed, 0 failed, 5 ignored (baseline before this milestone: 922) |
| Release build | `npx tauri build --bundles app,dmg` | `.app` produced (31 MB); DMG step refused by the sandbox (`hdiutil: create failed - Operation not permitted`) |
| Bundle contents | `ls Contents/MacOS`, `Contents/Resources/mpv_runtime` | `movie-party` binary 15.6 MB, 13 dylibs incl. `libmpv.2.dylib`, 9 licence texts |
| Protocol registration | `plutil -p Contents/Info.plist` | `CFBundleURLSchemes = [movieparty]`, `CFBundleIdentifier = app.movieparty.desktop`, version 0.9.9 |
| Clean install / first launch | packaged binary with `HOME=/tmp/mp-home` | started with no stderr output; created `~/Library/Application Support/Movie Party/movie_party.db` |
| SQLite migration | `PRAGMA user_version`, `sqlite_master` | schema version 9, 9 tables (`device_identity`, `friends`, `chat_messages`, `schedules`, `watchlist_entries`, `continue_watching`, `providers`, `cache_entries`, `friend_invites`) |
| Re-launch | same `HOME`, second start | version still 9, same database file, no re-migration |
| Signed manifest | `manifest.mjs keygen/create/verify` | valid manifest verifies; one changed byte in an artifact fails; an edited manifest fails the signature; `create` without a key refuses |
| Workflow syntax | `ruby -ryaml` on the four workflows | parse clean |

## Not verified (recorded, not hidden)

- **Windows**: installers are built in CI only. No human has installed or run a
  Windows build. The registry-registration path is compiled under
  `cfg(target_os = "windows")` and covered by tests for its key names only; it has
  never executed.
- **DMG artifact**: `hdiutil` cannot create a disk image inside this sandbox and the
  approved-outside-sandbox run was not authorised. The `.app` is the candidate
  artifact; the DMG must come from CI or a non-sandboxed run.
- **Upgrade from a previous release and reinstall-preserves-settings**: no older
  signed build is installed on this machine, so the migration path is covered by
  library tests and by re-launch idempotence, not by an actual upgrade.
- **Two-device synchronized playback**: still not observed; `docs/M2B_TWO_DEVICE_PROCEDURE.md`
  is the script. The loopback transfer and sync tests pass.
- **Provider playback**: no real provider account was loaded against this build.
  Only the YouTube path was live-verified, once, in October.
- **Safari extension**: `scripts/make-safari-extension.sh` needs Xcode, which this
  machine does not have; the private-beta steps are documented but were not
  executed here.
- **Notarization / Authenticode**: no credentials exist; the builds are ad-hoc
  signed (macOS) and unsigned (Windows). Unsigned software is not evidence of
  safety, and not evidence of malice; the docs say so and never suggest disabling
  Gatekeeper or SmartScreen.

## Conditions for the verdict

A macOS private beta may go ahead with the `.app` or a CI-built DMG, provided the
testers are told it is unsigned and unnotarized. A **public** release needs, in
order:

1. The owner generates a release keypair and adds `RELEASE_SIGNING_KEY` plus
   `docs/release-public-key.pem` (MP-063), so `release-integrity` can publish a
   verifiable manifest.
2. A real Windows install and launch on Windows 11 x64, with the companion
   registration exercised (MP-060's Windows half).
3. One real two-device local-playback run against a packaged build.
4. The third-party notice bundle (MP-064) and the TMDB attribution in the UI
   (MP-066).

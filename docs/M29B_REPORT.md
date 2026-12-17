# M29B — Release Integrity and Repository Cleanup

Date: 2026-12-17. Work is on `main`. No product features were added. Existing
generic-source negotiation, approval, companion security and provider adapter
work is untouched.

## 1. Immutable artifact storage

### Inventory and baseline verification (before migration)

All three existing candidates under `dist/rc/` were checksum-verified with
`shasum -a 256 -c SHA256SUMS` before any change (all OK). Their manifests verify
against the committed public key fingerprint
`f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9`, and all
three signatures are present.

| Candidate | Source commit | Artifact | Bytes | SHA-256 |
| --- | --- | --- | ---: | --- |
| M22A (root `dist/rc`) | `0b903f9c3055268d60dc2c45a476be0c18e3e3e9` | `Movie-Party-0.9.9-macos-aarch64.app.zip` | 16,320,861 | `c1e43a829623e694cddf45ededabdb2f8dc13adf1a1c249b83af6d28dc85d707` |
| M24A (`dist/rc/m24a`) | `2f1ffbfe98b393a292ddacc62a0916cf5499c3d9` | `Movie-Party-0.9.9-macos-aarch64-m24a.app.zip` | 32,027,510 | `111bede2d84d0d59104f37bfc1681d9586b8bafe8f06461d3b851fae6fead045` |
| M26B (`dist/rc/m26b`) | `6532516f028f2f4caa93854fa0d2000a07bdc1bf` | `Movie-Party-0.9.9-macos-aarch64-m26b.app.zip` | 63,414,160 | `692165f5c62957313239010591a17baef8521ea7c9691b5bcd611396919cd6b0` |

Metadata SHA-256s recorded for migration verification:

| Candidate | `release-manifest.json` | `release-manifest.sig` | `SHA256SUMS` |
| --- | --- | --- | --- |
| M22A | `40b21ffc3c62d8e5b09a413202f4571edfd68801144d9c2e49b903ad58641d66` | `6631de92c301b44d326524cf53d0e170ea871c1871e2f7e494321610d3fb9221` | `fd2c15322ab2196e81894094c9fb110dca63d6feaf15642e305847bd66422f33` |
| M24A | `764a26edaff9b4ef62144dd1c819c021b204046c22f15afc723826aa89ea1e65` | `002c9f7477ad94d93489d40322c0f248ad606204dff098a5118a6bbbe66a05fd` | `b16f8e1b2cb6ff9ffc98d754990bc9260a73080eff3147b9787cdbebee49c235` |
| M26B | `6b8492ab0a724a833e963c1e285902b688bd77946cde587154881e71fc45460c` | `4e94491e962c3f918a8d11227638696670d864a9857a4e5a187c73c9dfec4430` | `3a46aae78599c9f9f86538ab3677811fb1236e70a38f3ebdccb25924c8c7e5ec` |

Note: the M26B `SHA256SUMS` uses the build machine's absolute path
(`/Volumes/T7 Shield/.../dist/rc/m26b/...`). Migration preserves the file
byte-for-byte and verifies absolute entries by unique basename inside the
candidate directory.

### New storage design

`scripts/release/artifacts.mjs` implements the immutable store:

```
release-artifacts/                      # gitignored, outside dist/ and dependency cache
  v<version>/<40-char-source-sha>/       # one directory per candidate
    <artifact files>
    release-manifest.json
    release-manifest.sig
    SHA256SUMS
  migration-ledger.json                  # before/after streamed inventory
  .staging/<unique>/                     # mkdtemp per migration; never shared
```

* Streaming SHA-256 (`manifest.mjs:hashFile`) is used for every inventory and
  manifest check, so large archives are never read whole into memory.
* `migrate` verifies the source manifest signature, artifact hashes and
  `SHA256SUMS` before copying. It copies into a unique `mkdtemp` staging
  directory, re-hashes the staged copy, verifies the published copy and records
  a before/after inventory in `migration-ledger.json`.
* It refuses to overwrite an existing candidate with different bytes, treats an
  identical existing destination as `already-present`, and ignores stale or
  concurrent staging directories. A failed verification publishes nothing and
  leaves the source intact.
* `--prune-source` removes `dist/rc` only after all three candidates are present
  and verified and when every file in the source tree is accounted for.
* `verify` re-checks every candidate in the store against the committed public
  key, checksums and ledger.
* Legacy M22A/M24A archives contain AppleDouble noise (44 `__MACOSX` entries in
  M22A and M24A; M26B has 0 `__MACOSX` but contains `._*` files). They are kept
  byte-for-byte as signed historical artifacts because repacking them would
  invalidate their signed manifest hashes; only new archives are clean.

The Vite preservation plugin (`src/release/preserveReleaseArtifacts.ts`) remains
in `vite.config.ts` because the legacy `dist/rc` copies are preserved and were
not pruned. The one-time migration was executed without `--prune-source` in the
M30A run; all three candidates are in the immutable store and verified against
the baseline hashes above and the existing signed manifests (`signature ok`,
fingerprint `f4ef9d48…`). `dist/rc` remains byte-identical to the migrated
copies. Removing the plugin requires the separately approved cleanup of
`dist/rc` and is not part of this batch.

### Execution status

The one-time migration was executed in the M30A run and verified (three
candidates migrated, 12 file hashes matched baseline, existing signatures
verified with `docs/release-public-key.json`); it was not re-copied or re-signed
in the closeout. Legacy candidates remain preserved under `dist/rc/`.

## 2. Signing public key (MP-122)

* `docs/release-public-key.json` is the explicitly allowed public-key format:
  `format: "spki-pem"`, `algorithm: "ed25519"`, the verbatim SPKI PEM and
  `fingerprint_sha256`. Its fingerprint was verified with `manifest.mjs
  fingerprint` as
  `f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9`, matching
  `docs/RELEASE_INTEGRITY.md` and all three existing manifests.
* The raw `docs/release-public-key.pem` remains untracked under owner control;
  no private signing material is tracked, printed or disguised. The secret-file
  guard is not weakened.
* `scripts/release/manifest.mjs` now accepts raw SPKI PEM or the JSON wrapper,
  and rejects any input containing `PRIVATE KEY`, any non-Ed25519 key, and any
  JSON fingerprint mismatch.
* `verify` rejects malformed JSON/signatures, tampered manifests, substituted
  artifacts (size or streamed SHA-256 mismatch), unexpected signing keys (a
  manifest whose `signing.public_key_sha256` disagrees with the verifying key),
  and malformed metadata (schema, product, version, timestamp, URL, artifact
  names including path traversal/reserved names, duplicate platforms/names,
  digest format). Artifacts are hashed with a stream.
* `keygen` can write the tracked public-key JSON directly with
  `--public-json docs/release-public-key.json`.
* Tests: `src/release/releaseIntegrity.test.ts` (fingerprint, create/verify,
  tampered manifest, substituted artifact, unexpected key, malformed metadata,
  malformed JSON/signature, private-key rejection, JSON fingerprint mismatch).

## 3. Archive and installer hygiene (MP-126)

`scripts/release/archive-macos.mjs` produces clean immutable archives:

* Output path: `release-artifacts/v<version>/<40-char-sha>/Movie-Party-v<version>-<sha12>-macos-aarch64.app.zip`
  plus `release-provenance.json` and merged `SHA256SUMS`; refuses to overwrite an
  existing archive or provenance file.
* Archiving lists files explicitly and runs `zip -X -y` (no extra attributes,
  symlinks preserved), excluding `__MACOSX/`, `._*`, `.DS_Store` and `.gitkeep`.
* Verifies the source and the extracted archive: required app binary executable,
  `_CodeSignature/CodeResources`, `mpv_runtime/libmpv.dylib`, subtitle-capable
  FFmpeg/libass stack (`libass`, `libavcodec`, `libavformat`, `libswresample`,
  `libfribidi`, `libharfbuzz`, `libfreetype`), non-empty
  `THIRD_PARTY_NOTICES.md` covering FFmpeg and libass, non-empty bundle
  identifier, matching version, executable name `movie-party`,
  `movieparty` deep-link scheme, and `codesign --verify --deep --strict` when on
  macOS without `--skip-codesign`.
* Rejects accidental credentials or development caches (`node_modules`, `.git`,
  `target`, `.vite`, `.cache`, `.env*`, key/signing files, SSH private keys,
  test-fixture directories).
* Bundle inspection on this machine's existing release bundle confirmed
  `codesign --verify --deep --strict` succeeds, `Info.plist` declares
  `app.movieparty.desktop` and the `movieparty` URL scheme, notices mention
  FFmpeg/libass, and `mpv_runtime/` contains libmpv plus libass/FFmpeg/fribidi/
  harfbuzz/freetype dylibs. Native-messaging host manifests are generated at
  runtime by `companion.rs` (owner opt-in), with the app binary as host; the
  bundle supplies the executable.
* Tests: `src/release/macosArchive.test.ts` (clean entries, executable
  permissions, symlinks, provenance/checksums, no-overwrite, credential/cache
  rejection, missing libass/version mismatch).

## 4. Minor issue disposition

| Issue | Disposition |
| --- | --- |
| MP-007 | Accepted as hygiene drift; no mass reformat (formatting-only cleanup stays separate; `prettier` is not a CI gate). |
| MP-010 | Removed unreachable `shared_stream` implementation (zero callers after dependency grep); module declaration removed from `media/mod.rs`; Provider Shared remains disabled. File is retained as an empty placeholder comment; deleting the tracked path needs owner approval. |
| MP-011 | `reportPlayback` retained as documented dead surface; no automatic invocation and no telemetry sink. Local diagnostics/no automatic telemetry remains the baseline. |
| MP-012 | Confirmed `hysteresis_ms: 40` in `src-tauri/src/sync/policy.rs`; keep the micro-drift policy unless measured evidence changes it. |
| MP-013 | Protected-provider capture remains disabled; `shared_available: false` gate retained. |
| MP-014 | Retain ad-hoc signing and secure manual signed updates; no paid distribution infrastructure or auto-updater introduced. |
| MP-052 | No history rewrite; no confirmed live credential found in this review; active credential rotation (if owner confirms one) stays with owner. |
| MP-118 | Already fixed in M28A; no change. |
| MP-122 | Fixed as described in §2. |
| MP-126 | Fixed for new builds via clean archive script/workflow; legacy archives preserved untouched and documented. |

## 5. Packaging readiness and workflow changes

* `.github/workflows/rc-build.yml` (manual, no inputs; version from
  `package.json`, source SHA from `github.sha`):
  * Windows: stages
    `release-artifacts/v<version>/<full-sha>/Movie-Party-v<version>-<sha12>-windows-x64-setup.exe`
    with `release-provenance.json` and `SHA256SUMS`; uploads artifact
    `Movie-Party-v<version>-<full-sha>-RC-Windows-x64`.
  * macOS: runs `scripts/release/archive-macos.mjs` for the clean app zip,
    copies the DMG to
    `Movie-Party-v<version>-<sha12>-macos-aarch64.dmg`, regenerates
    `SHA256SUMS`; uploads artifact
    `Movie-Party-v<version>-<full-sha>-RC-macOS-arm64`.
  * Exact dispatch: `gh workflow run rc-build.yml --ref main`.
* `.github/workflows/release.yml`: integrity job now verifies with
  `docs/release-public-key.json`; signing secret remains
  `RELEASE_SIGNING_KEY`; no public release was published.
* `.gitignore`: added `release-artifacts/` (immutable store is never committed).

## 6. Checks actually run and remaining blockers

Run during M29B/M30A closeout:

* `shasum -a 256 -c SHA256SUMS` for `dist/rc`, `dist/rc/m24a`, `dist/rc/m26b`:
  all OK (baseline hashes above; M30A verified the migrated store against these
  and existing signatures).
* `node scripts/release/manifest.mjs fingerprint --public-key docs/release-public-key.pem`:
  exit 0, fingerprint `f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9`.
* `codesign --verify --deep --strict --verbose=1 "target/release/bundle/macos/Movie Party.app"`:
  valid; `otool -L` on bundled `libmpv.dylib` lists libass/FFmpeg libraries.
* `unzip -l` checks: M22A 44 `__MACOSX`, M24A 44 `__MACOSX`, M26B 0 `__MACOSX`
  (with `._*` AppleDouble files).
* `node --check` passed for `scripts/release/artifacts.mjs`,
  `archive-macos.mjs` and `manifest.mjs`.
* Ruby YAML parse passed for `.github/workflows/rc-build.yml` and `.github/workflows/release.yml`.
* `npx vitest run src/release` — 4 files, 28 tests passed (M30A run and rerun
  after closeout lint fixes in `releaseArtifacts.test.ts`,
  `releaseIntegrity.test.ts` and `macosArchive.test.ts`).
* Full `npx vitest run` — 65 files, 789 tests passed; `tsc --noEmit` exit 0;
  `eslint . --max-warnings=0` exit 0; isolated T7 `vite build` exit 0.

Remaining blockers (not M29B failures):

* Git push to `main`: `GITHUB_TOKEN` is unset; commits remain local. Hosted CI
  and macOS/Windows release candidates have no exact-SHA evidence.
* Real macOS archive test against the built app bundle (synthetic tests cover
  archive hygiene; manual command remains:
  `node scripts/release/archive-macos.mjs --app "target/release/bundle/macos/Movie Party.app" --version 0.9.9 --source-sha "$(git rev-parse HEAD)" --artifact-dir release-artifacts`).
* Live Safari/extension loading, provider sessions (MP-084/085/086), pruning
  `dist/rc` and physical acceptance remain separate and require owner approval
  or hardware; no browser or packaged app was launched on this machine.

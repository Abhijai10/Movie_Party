# Release process

**0.9.10 promotion is on hold.** See [final release acceptance](M35_FINAL_RELEASE_ACCEPTANCE.md) for the exact-source private candidates, independent evidence and open gates. The descriptions below document the existing workflows, not permission to dispatch them. In particular, live upload can precede signature verification; it is not a fail-closed publication gate.

How Movie Party is released, what the artifacts are, and what is deliberately *not* in place.
Written after the v0.9.8 post-mortem, which found three consecutive releases shipping the wrong
release notes.

---

## 1. Cutting a release

**There are two publishing paths, and this section used to claim there was one.** That claim was wrong
and it matters, because the second one can add an asset to an *existing* release — so "frozen" is a
convention here, not something the workflows enforce.

There is also a third build workflow, `rc-build.yml`, which **cannot publish at all** — see below.

### `release.yml` — the main path

Runs on:

* a **`v*` tag push**, or
* **manual dispatch** (`workflow_dispatch`) with a `tag` input — the recovery path when a tag's
  workflow needed a fix after the tag was pushed. Tags are **never** re-created. The dispatch
  builds the code at the selected ref and attaches the artifacts to the existing release, because
  `tauri-action` appends to an existing release rather than replacing it.

**It is gated on the version check.** The `version-consistency` job (a reusable workflow,
`.github/workflows/version-consistency.yml`, also called by `ci.yml`) asserts that `package.json`,
`src-tauri/tauri.conf.json`, `src-tauri/Cargo.toml` and `Cargo.lock` all declare the same version, and
`publish-tauri` declares `needs: [resolve-matrix, version-consistency, release-gates]`. **A mismatch
fails the job and the publish never starts.** This matters because `ci.yml` is `workflow_dispatch`-only:
before the check was moved onto this path, nothing ran on a tag push at all, so a tag whose declarations
disagreed would have published a mislabelled release with every gate green.

**`release-gates`** (`.github/workflows/release-gates.yml`, reusable) is a second, later addition: the
version check proves the declarations agree, not that the code works. It runs `pnpm lint`, `pnpm test`,
`pnpm build` and, on macOS, `cargo fmt --check`, `cargo clippy --all-targets --all-features -- -D
warnings` and `cargo test --lib`. `release.yml`, `build.yml` and `rc-build.yml` all call it, so every
path that can attach an installer to a release is gated by the same commands CI runs.

### The signed manifest job

After both installers have been published, `release-integrity` downloads the release's assets, writes
`release-manifest.json` (platform, size, SHA-256 per installer), signs it with the Ed25519 release key
and uploads the manifest, its signature and a `SHA256SUMS` file. It **fails** when
`RELEASE_SIGNING_KEY` or `docs/release-public-key.json` is missing, because an unsigned manifest proves
nothing. Key generation, rotation and the user-side verification steps are in
`docs/RELEASE_INTEGRITY.md`.

### `build.yml` — the Windows installer, which also publishes

`build.yml` is **manual-only** (`workflow_dispatch`) and builds just the Windows NSIS installer — the
single most expensive job in the repo, so it is run deliberately. It is not a separate product: if it is
dispatched **against a `v*` tag**, its final step attaches the installer to that tag's release
(`if: startsWith(github.ref, 'refs/tags/v')`, `fail_on_unmatched_files: true`).

Two consequences worth knowing before you dispatch it:

* it **adds an asset to an existing release**, so running it against an old tag changes that release's
  asset list. Nothing prevents it, and nothing warns you;
* it now depends on `release-gates` (lint, unit tests, build, Rust gate) before it builds or uploads.

So: treat dispatching either workflow against a `v*` tag as a publishing action, not a build.

### `rc-build.yml` — the RC/test artifact build, which never publishes

`rc-build.yml` is **manual-only** (`workflow_dispatch`) and exists for one purpose: producing the
installers used for **private physical testing**, without any possibility of touching a release.

```
gh workflow run rc-build.yml --ref main
```

It builds **both** platforms by default (Windows x64 NSIS `.exe`, macOS Apple Silicon `.dmg` + clean
`.app.zip`), using the same pinned Rust/Node/pnpm versions, the same libmpv staging process and the
same pinned hashes as `ci.yml`/`release.yml`. It then:

* stages each installer under the immutable, source-identified path
  `release-artifacts/v<version>/<full-github-sha>/` with a filename containing the version and first
  12 characters of the SHA (`Movie-Party-v<version>-<sha12>-windows-x64-setup.exe` or
  `Movie-Party-v<version>-<sha12>-macos-aarch64.{app.zip,dmg}`), plus `release-provenance.json` and
  `SHA256SUMS`; the macOS archive is built by `scripts/release/archive-macos.mjs` (no `__MACOSX`,
  `._*`, `.DS_Store` or `.gitkeep` entries; bundle contents, executable permissions, symlinks and
  ad-hoc signature verified) and refuses to overwrite an existing artifact;
* uploads each platform's directory with `actions/upload-artifact` (never a release asset) as
  `Movie-Party-v<version>-<full-sha>-RC-Windows-x64` / `Movie-Party-v<version>-<full-sha>-RC-macOS-arm64`;
* uses `if-no-files-found: error`, so a missing artifact fails the job instead of passing silently;
* runs with `permissions: contents: read`, so the token **cannot** create a tag or a release even if a
  step were added by mistake.

Inputs: none. Dispatch against `main` (or a specific commit); the workflow version comes from
`package.json` and `github.sha` identifies the output path and artifact names.

It has no publishing step, no `tagName`, no `tauri-action`, and no `softprops/action-gh-release`. It
is the safe way to produce a testable binary from any ref — including a bare `main` commit — whereas
`build.yml` and `release.yml` both become publishing actions when pointed at a `v*` tag.

### `resolve-matrix`

The `resolve-matrix` job in `release.yml` decides which legs run (`all` / `macos` / `windows`), so a
macOS-only rebuild does not pay for the Windows build again. Legs:

| Leg | Runner | Target |
|---|---|---|
| macOS | `macos-latest` | `aarch64-apple-darwin` |
| Windows | `windows-latest` | `x86_64-pc-windows-msvc` |

It also resolves the **pre-release flag** in the same job, so the two legs cannot disagree. The
default is `true`: v0.9.9 is a beta, and a release accidentally published as *stable* is far harder to
walk back than one accidentally published as a *pre-release*. A tag push (which carries no inputs)
takes that same default; a manual dispatch can opt out by setting the `prerelease` input to `false`.
`tauri-action` receives the resolved value — there is no hardcoded `prerelease:` left in the workflow.

### The libmpv runtime is staged per platform, not committed

`src-tauri/mpv_runtime/` is gitignored (large LGPL binaries), so **each leg stages its own runtime**
before building:

* **macOS** — `scripts/build-libmpv-macos.sh` compiles LGPL `ffmpeg`/`libplacebo`/`harfbuzz`/`libass`/
  `libmpv` from pinned sources with `@loader_path`-relative install names, then
  `scripts/stage-libmpv-macos.sh` installs them. Slow (~20–40 min), but license-correct: Homebrew's
  `mpv` is GPL and cannot be bundled into this proprietary app. **All six source tarballs are now
  SHA-256-verified before extraction** (`fetch_verified`), because these sources are compiled into the
  binary that ships. If a digest check fails, check whether upstream re-tagged or GitHub regenerated the
  archive before assuming compromise — and never delete the check to make it pass.
* **Windows** — downloads `mpv-winbuild-cmake`'s self-contained LGPL dev archive and stages
  `libmpv-2.dll` as `mpv-2.dll`, which is what `mpv_backend.rs` loads at runtime. **The archive's
  SHA-256 is pinned and verified before extraction** (`Get-FileHash`), because pinning the asset *name*
  does not pin its *bytes*.

**The macOS ffmpeg build must include local-network protocols.** The guest plays Local Perfect
through a loopback HTTP range server (`http://127.0.0.1:<port>`), and libavformat is the only
component that can open it: `--enable-network --enable-protocol=tcp --enable-protocol=http`. Without
them libmpv answers *"Protocol not found. Make sure FFmpeg is compiled with networking support"* and
every guest playback fails — which is what the 0.9.9 runtime did. The release workflow now runs
`real_range_server_playback_test` against the runtime it just built, so a build missing those flags
fails the release instead of shipping.

A **local** macOS release build needs the runtime staged by hand first
(`./scripts/stage-libmpv-macos.sh`); otherwise the bundle simply ships without it and plays nothing.
A system-wide `mpv` install is never used.

### The TMDB credential

`VITE_TMDB_TOKEN` (repo secret, never committed) is baked into the frontend at build time so both
installs get Home posters out of the box. A key pasted in Settings overrides it per device, so a
retired shared key never strands an install.

**Decision: it is a client-side credential, and it is exposed in the built app.** This is stated
plainly rather than glossed, because the opposite is easy to assume:

* Vite **statically inlines** every `VITE_*` value into the JavaScript bundle. The key is therefore
  present in `dist/` and in every installer built from it, and is **recoverable by anyone who has an
  installer** — no special tooling required.
* It follows that the key must be **safe to expose** and **rotatable**, and it is treated that way.
  "Not committed to the repo" prevents a *source* leak (forks, archives, `git log`); it does **not**
  make the value secret in the shipped product, and the project does not claim that it does.
* **If it must remain secret, it cannot be shipped this way.** The options would be to serve it from
  a backend, or to require each device to paste its own key in Settings and ship no default at all.
  Neither is warranted for a private two-person RC, so for this release the credential stays bundled
  and is documented as public-and-rotatable instead.

The comments in `src/home/tmdbFeed.ts`, `src/vite-env.d.ts`, `.env.example`, `release.yml` and the
README all say the same thing, so the claim cannot drift between them.

### Gating: what must be true before a `v*` tag is pushed

**A `v*` tag is never safe merely because the version-consistency check passed.** That check proves the
four version declarations agree — nothing more. It says nothing about whether the code works, whether
the tests pass on the tagged commit, or whether the product has ever been run by a human.

The release procedure is therefore a strict sequence, and each step consumes the *output* of the
previous one. The **same commit SHA** must survive all of it:

| # | Step | Evidence required | Where |
|---|---|---|---|
| 1 | Freeze the candidate | One exact SHA, recorded | — |
| 2 | Full CI green **on that SHA** | `ci.yml` run whose `headSha` equals the candidate — every job, not just "started" | Actions → CI |
| 3 | Physical beta green **on that SHA** | Two devices, both built from that SHA, real media, real audio, recorded evidence | `BATCH7B_REAL_BETA_VALIDATION.md` |
| 4 | Final read-only GO audit **on that SHA** | No P0/P1, no unresolved stable-scope P2, tested SHA == SHA to be tagged | audit report |
| 5 | Tag + release | Only now | `release.yml` |

Two rules that fall out of this:

* **If any source or workflow change lands after step 2, the SHA moves and steps 2–4 must be repeated.**
  A documentation-only commit also moves `HEAD`; the equivalence check
  (`git diff --stat <audited-sha>..HEAD -- src/ src-tauri/` prints nothing) is what lets a doc commit be
  waved through, and it must be *run*, not assumed.
* **CI success is not a substitute for step 3.** `ci.yml` skips the real-libmpv and real-Chrome tests
  by design, so a green CI run opened no window, played no frame and produced no sound.

This is a documentation-only gate: the workflows cannot enforce step 3, so the enforcement is the
procedure above. Adding automation for a step that fundamentally requires two physical machines would
be theatre.

---

## 2. Release notes and the release body

**The body is generated; it is never written into the workflow.** The `Derive the release body from
RELEASE_NOTES.md` step:

1. takes the version from the tag (`v0.9.8` → `0.9.8`);
2. extracts that version's `## <version>` section from `RELEASE_NOTES.md`, up to the next `## `
   heading;
3. appends `docs/RELEASE_BODY_FOOTER.md`, which carries the parts that are identical for every
   release (downloads, the macOS first-launch warning, the no-auto-update statement);
4. passes the result to `tauri-action` as `releaseBody`.

**A missing section fails the release.** If `RELEASE_NOTES.md` has no `## <version>` section for the
tag, the step exits non-zero with an `::error` annotation. Publishing notes for the wrong version is
worse than publishing none.

### Why this exists

The body used to be a hardcoded string in `release.yml`. It was written for **v0.9.5** and then
reused **verbatim** for v0.9.6 and v0.9.8, so all three releases advertised v0.9.5's changes
("shared TMDB key", "compact ready buttons", "macOS call permissions") and said nothing about their
own. The published v0.9.8 body described work that had shipped two releases earlier.

**Do not paste a body into `releaseBody` again.** Version-specific prose belongs in
`RELEASE_NOTES.md`; release mechanics belong in `docs/RELEASE_BODY_FOOTER.md`.

### Adding a version

Add a new `## <version> (short title)` section at the **top** of `RELEASE_NOTES.md`. Never rewrite
older sections — they are the historical record and the source for that tag's body.

---

## 3. macOS signing and Gatekeeper

**Current state: ad-hoc signed, NOT notarized.** There is no Apple Developer ID signature and no
notarization ticket, because notarization requires a paid Apple Developer account.

**The ad-hoc signature is now actually applied at build time.** `tauri.conf.json` carries:

```json
"macOS": { "signingIdentity": "-", "hardenedRuntime": false }
```

This was **missing until 2026-10-20**, and its absence was a real defect, not merely a missing
notarization ticket. With no `signingIdentity`, Tauri did not codesign the bundle at all — the app
shipped with only the **linker's** ad-hoc signature on the Mach-O executable, no
`Contents/_CodeSignature/CodeResources`, and a hash-based identifier (`movie_party-<hex>`) instead of
`app.movieparty.desktop`. The result:

* `codesign --verify --deep --strict` failed with
  **"code has no resources but signature indicates they must be present"**;
* `spctl -a -t exec` rejected the app for that reason;
* macOS therefore reported *"'Movie Party' is damaged and can't be opened"* — the **damaged**
  wording, not the usual "unidentified developer" one. A genuinely invalid bundle signature is a
  different and worse condition than an unnotarized one, and it is why the documented workaround
  could not be relied on.

With `signingIdentity: "-"` the build prints `Signing with identity "-"`, and the result verifies:
`_CodeSignature/CodeResources` is present, `codesign --verify --deep --strict` reports **"valid on
disk" / "satisfies its Designated Requirement"**, the identifier is `app.movieparty.desktop`, and
`flags=0x2(adhoc)` replaces `flags=0x20002(adhoc,linker-signed)`. Gatekeeper still rejects the app
(it is not notarized), but for the **normal** reason, so the Control-click → Open workaround behaves
as documented.

**`hardenedRuntime` is deliberately `false`.** Hardened runtime enables library validation, which
would refuse to load the unsigned bundled `libmpv.dylib` and its siblings from
`Contents/Resources/mpv_runtime/` — the app would build, sign and then fail to play anything. Since
there is no notarization to require hardened runtime, turning it off is the correct trade for this
build. If a Developer ID is ever obtained, hardened runtime becomes mandatory and the dylibs must be
signed with the same identity (or an
`com.apple.security.cs.disable-library-validation` entitlement added).

### Windows signing — unsigned, and that is the whole story

The NSIS installer carries **no Authenticode signature** (verified: the PE Certificate Table is
empty). Windows SmartScreen therefore blocks the first run with *"Windows protected your PC"*. There
is no build-side fix without a paid code-signing certificate; the only remedy is the documented
**More info → Run anyway** bypass, which is now in the README and the release body.

Do not describe the Windows installer as signed, and do not treat a SmartScreen prompt as evidence of
a corrupt download.

Consequences, and what to tell users:

* Gatekeeper **will** refuse the first launch. The wording varies by macOS version — most commonly
  *"Movie Party" is damaged and can't be opened*, or *"cannot be opened because Apple cannot check it
  for malicious software"*, or *"Apple could not verify…"*.
* **The "damaged" wording is not a build defect.** It is the standard response to any unnotarized
  app, and it is the single most likely thing a tester will report as a broken download.
* The user opens it once via **Control-click → Open → Open**, or clears the flag with
  `xattr -d com.apple.quarantine "/Applications/Movie Party.app"`.
* Users must **not** be told to disable Gatekeeper system-wide.

The README carries the user-facing walkthrough; the release body carries a short version of it.

**Notarizing would require**: an Apple Developer Program membership, a Developer ID Application
certificate, and a `codesign` + `notarytool submit --wait` + `stapler staple` pass in the macOS leg of
`release.yml` with the certificate and an app-specific password in CI secrets. Until that exists, every
macOS release needs the first-launch workaround.

**This is spec-sanctioned, not an oversight.** `docs/core_docs/MASTER_PRD.md` (status: *Architecture
Locked for V1*) carries "PHASE 32 — OPTIONAL RELEASE HARDENING", explicitly gated on "only if the
project proves worthwhile", listing `signed macOS build`, `code signing`, `auto update`, `crash
reporting` and `proper onboarding` as deferred. The PRD is a locked document — do not edit it to match
reality; update this file instead.

---

## 4. Artifacts

| Artifact | Published | Notes |
|---|---|---|
| `Movie.Party_<version>_aarch64.dmg` | yes | the macOS distribution artifact |
| `Movie.Party_<version>_x64-setup.exe` | yes | Windows 11 x64 NSIS installer |
| `Movie.Party_aarch64.app.tar.gz` | yes | see below |

### Decision: the `.app.tar.gz` stays, documented as not-an-updater-artifact

It exists because `bundle.targets` includes `"app"`; it is **not** produced by any updater feature.
It is a plain compressed copy of the `.app` bundle, and the decision is to **keep publishing it**
while saying plainly what it is, because:

* it is the only way to obtain the raw `.app` without mounting a `.dmg`;
* removing it means changing `bundle.targets`, and `dmg` is built from the `app` output — a build
  configuration change with real risk and no user-facing benefit;
* the actual problem was never its existence, it was the **silence**. An unexplained
  `*.app.tar.gz` next to a `.dmg` reads exactly like a Tauri updater artifact, and users could
  reasonably wait for an auto-update that will never come.

So it is now labelled in both the README and the release body as a portable archive, explicitly
**not** an update artifact, and explicitly unsigned.

If the maintainer would rather stop publishing it, the change is to drop `"app"` from
`bundle.targets` in `src-tauri/tauri.conf.json` and confirm the `.dmg` still builds — verify on a real
release, not in CI, because the `dmg` target depends on the `app` output.

---

## 5. Updates: there are none

**Movie Party has no update mechanism**, and per `MASTER_PRD.md` Phase 32 that is deferred by design
(see §3) rather than an unfinished feature. Verified absent from the repository:

| Required for auto-update | Present? |
|---|---|
| `tauri-plugin-updater` in `src-tauri/Cargo.toml` | no |
| `@tauri-apps/plugin-updater` in `package.json` | no |
| `plugins.updater` (`pubkey` + `endpoints`) in `tauri.conf.json` | no |
| Update signing keypair / `.sig` files | no |
| `latest.json` manifest | no |
| `bundle.createUpdaterArtifacts` | no |

The app never checks for an update and never installs one. **Updating means downloading the new
release and replacing the app**, and the release body says so.

**Enabling a real updater would require all of:** the plugin on both sides; a keypair from
`tauri signer generate` with the private key in CI secrets and the public key in `tauri.conf.json`;
`bundle.createUpdaterArtifacts: true` so `.sig` files are produced and uploaded; a `latest.json`
published at the configured endpoint; and — realistically — **macOS code signing and notarization
first**, because an updater that swaps the `.app` in place cannot work reliably against an adhoc-signed
bundle that Gatekeeper refuses.

Do not advertise the tarball as an update artifact in the meantime.

---

## 6. After publishing: verification checklist

Run these against the **release page**, not the workflow log.

- [ ] Both platform artifacts are present and `uploaded`: the `.dmg` (or `.exe`) for each leg that was
      supposed to run.
- [ ] The **release body matches the tag's version** and describes *that* release's changes. This is
      the check that v0.9.5–v0.9.8 all failed — read it, do not assume it.
- [ ] The body contains the macOS first-launch section and the no-auto-update statement (i.e. the
      footer was appended).
- [ ] `git rev-list -n1 <tag>` still points at the intended commit, and no other tag moved.

```bash
gh release view <tag> --json assets --jq '.assets[] | "\(.name)  \(.state)"'
gh release view <tag> --json body --jq '.body' | head -20
```

If a leg fails after the build succeeded (e.g. a transient `Error saving asset` on upload), re-run only
the failed job — `gh run rerun <run-id> --failed` — rather than re-dispatching the whole workflow.

---

## 7. Release-candidate packaging (M22A)

The M22A candidate is built **from the exact release commit, on this Mac**, and then verified
locally. Nothing is published. The steps below are the ones that were run; the results, hashes and
what was blocked are in `docs/M22A_REPORT.md`.

```bash
# 0. The tree the artifact comes from. The SHA this prints is baked into the
#    binary by src-tauri/build.rs and shown in Settings → About → Build.
git rev-parse HEAD && git status --porcelain   # must be empty

# 1. Frontend and lockstep checks
pnpm install --frozen-lockfile   # lockfile must match
pnpm build                       # tsc + vite → dist/
npx tsc --noEmit
npx vitest run

# 2. Notices must be current before they are bundled
node scripts/release/generate-notices.mjs --check

# 3. The macOS bundle (no DMG: hdiutil is blocked in the agent sandbox)
#    If pnpm's store lives outside the project the agent sandbox blocks it; build
#    the frontend first (step 1) and skip the hook:
npx tauri build --bundles app --config '{"build":{"beforeBuildCommand":""}}'

# 4. What "verified bundle" means — all of these are checked, not assumed
test -f "src-tauri/target/release/bundle/macos/Movie Party.app/Contents/Resources/mpv_runtime/libmpv.dylib"
test -f "src-tauri/target/release/bundle/macos/Movie Party.app/Contents/Resources/third-party/THIRD_PARTY_NOTICES.md"
codesign -dv "src-tauri/target/release/bundle/macos/Movie Party.app" 2>&1   # adhoc signature
/usr/libexec/PlistBuddy -c 'Print :CFBundleShortVersionString' \
  "src-tauri/target/release/bundle/macos/Movie Party.app/Contents/Info.plist"

# 5. Artifact + checksums + signed manifest (M29B: outside dist/, keyed by version + source SHA)
#    The legacy dist/rc candidates were migrated to release-artifacts/ with streaming
#    hash verification; see docs/M29B_REPORT.md and release-artifacts/migration-ledger.json.
SOURCE_SHA="$(git rev-parse HEAD)"
node scripts/release/archive-macos.mjs \
  --app "src-tauri/target/release/bundle/macos/Movie Party.app" \
  --version 0.9.9 --source-sha "$SOURCE_SHA" --artifact-dir release-artifacts
ARTIFACT_DIR="release-artifacts/v0.9.9/$SOURCE_SHA"
node scripts/release/manifest.mjs create --version 0.9.9 \
  --artifact "macos-aarch64:$ARTIFACT_DIR/Movie-Party-v0.9.9-${SOURCE_SHA:0:12}-macos-aarch64.app.zip" \
  --out "$ARTIFACT_DIR" --key "$MOVIE_PARTY_RELEASE_KEY" --channel beta
node scripts/release/manifest.mjs verify \
  --manifest "$ARTIFACT_DIR/release-manifest.json" \
  --signature "$ARTIFACT_DIR/release-manifest.sig" \
  --public-key docs/release-public-key.json --assets "$ARTIFACT_DIR"
node scripts/release/artifacts.mjs verify --artifact-dir release-artifacts \
  --public-key docs/release-public-key.json
```

The signing key is owner-managed: it lives outside the repository (default
`~/.movie-party-release-keys/release-signing-key.pem`, mode 600) and is passed as a path, never
printed. The matching public key is committed at `docs/release-public-key.json` (SPKI PEM in the
explicitly allowed JSON wrapper; raw private-key material is refused); `fingerprint` prints its SPKI
digest so a user can compare it with `RELEASE_INTEGRITY.md`. Rotating the key means regenerating the
pair, replacing the public key in the same commit as the doc update, and signing the next manifest
with the new key — old manifests then fail verification, which is the point.

### What cannot be done from this machine

| Step | Why | How to do it |
| --- | --- | --- |
| Windows x64 installer at this SHA | macOS-only host; NSIS cross-build is unsupported by Tauri | `gh workflow run rc-build.yml --ref <sha>` (needs `GITHUB_TOKEN`) |
| DMG | `hdiutil` is denied by the OS sandbox | `release.yml` on Actions, or run the same `npx tauri build` on an unsandboxed Mac |
| CI/RC runs at this SHA | The workspace has no GitHub token | Push, then `gh workflow run ci.yml --ref main` and `rc-build.yml` with the same ref, and read the run for that SHA |
| Installed-app acceptance | Installing into `/Applications` and launching the packaged app are blocked by this project's testing rule (Keychain/browser rule) unless the owner explicitly authorizes the install and launch | Owner-run install from the verified zip, using `docs/RELEASE_INTEGRITY.md` and the rollback note in `docs/M22A_REPORT.md` |

## 8. Private 0.9.10 packaging checkpoint

[Private engineering handoff and exact artifact inventory](M35B_PRIVATE_TEST_PACKAGES.md) records the d9e1d0a9b3f8 macOS arm64 archive, unsigned Windows x64 installer from private RC #9, Chrome/Edge companion and mobile remote assets, with source parity and checksum evidence. These are not a public release. Ordinary CI #63 did not build that Windows installer. Hosted Mac RC failed at archive staging; the relative path was corrected and verified locally, without a hosted rerun. A future private build must identify its dispatch ref rather than assume a documentation SHA is that original package source.

For this Mac candidate, the pinned LGPL FFmpeg needed unused X11 disabled in staging, and the signed staged runtime had to omit the empty directory placeholder before clean archiving. Do not rely on a build machine’s available Homebrew libraries or skip signature verification. The report covers Windows/Safari and manifest gaps explicitly. Owner must use the normal OS installation path, not a security override.

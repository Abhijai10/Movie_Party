# Release integrity — signed metadata and manual updates

Movie Party ships **no automatic updater**. There is no in-app code that
downloads or replaces an executable, and nothing in the app can start a
download of an update on its own. An update is a manual download from the GitHub release
page, and this document describes the metadata that lets a user check what they
downloaded.

## Why there is no automatic updater

An updater that replaces an executable is only safe when the replacement is
verified against an authority the app already trusts. The public verifier is
tracked; the corresponding private release key stays with the owner, outside CI
and the repository. No automatic download, replacement or rollback workflow is
implemented or approved. The manual path below is the honest version of the same guarantee: a
signature over a manifest, verified by the user before they install.

Note the two different things:

- **Release metadata signature (implemented here).** Proves the file and the
  version/checksum list came from this project's release key.
- **Platform code signing (not implemented).** macOS notarization and Windows
  Authenticode prove the platform vendor trusts the publisher. Both need
  credentials this project does not have. An unsigned or unnotarized build is
  therefore *not evidence of safety, and not evidence of malice* — it is
  evidence that nobody paid a vendor to vouch for it. Verify the checksum and
  read what the build does.

## What a release publishes

| File | What it is |
| --- | --- |
| `release-manifest.json` | Every installer in the release with its platform, byte size and SHA-256, plus product, version, channel and release time |
| `release-manifest.sig` | Ed25519 signature (base64) over the manifest's exact bytes |
| `SHA256SUMS` | The same digests in `sha256sum -c` format, for users without Node |
| `docs/release-public-key.json` | The verified SPKI public key the signature is checked against (committed; changes only on rotation). See "Public-key tracking policy" below |

New exact-source manifests also bind the full source SHA, protocol and the digest of release-package-evidence.json. The owner signs the complete set locally, using the existing pinned public authority.
All hosted workflows are read-only private candidate builders. No CI release signing or public attachment is permitted. The offline complete-set gate in [Release process](RELEASE_PROCESS.md) checks the existing authority, both platform artifacts, exact evidence, complete checksums and trust gates before any explicit future owner-approved promotion.

## Verifying a download

With Node 20+ in a checkout of this repository:

```bash
node scripts/release/manifest.mjs verify \
  --manifest release-manifest.json \
  --signature release-manifest.sig \
  --public-key docs/release-public-key.json \
  --assets ./downloads
```

An optional corruption check, not proof of publisher identity: in the directory holding the installers and `SHA256SUMS`:

```bash
shasum -a 256 -c SHA256SUMS     # macOS
sha256sum -c SHA256SUMS         # Linux / Git Bash on Windows
```

A checksum file downloaded alongside the package is not independent proof of origin. Without a trusted signature verification, do not install. A mismatch means the bytes do not match: do not install.
A signature that does not verify means the manifest itself was edited or came
from another key.

For backups, recovery choices and the exact limits of local upgrade testing, see [Manual upgrade and recovery](M41I_MANUAL_UPGRADE.md).

## Key management
Use the existing locally held Ed25519 private release key, only on the owner's Mac; do not generate a replacement or put it in GitHub secrets. The committed docs/release-public-key.json is an SPKI public key, pinned by fingerprint; it is not signing material. For a genuinely new signed complete set the owner locally invokes manifest.mjs create with the exact version, both platform artifacts, --source-sha, --protocol 1.0, --evidence release-package-evidence.json and the existing private key supplied locally as a file path. Verify immediately with manifest.mjs verify and the complete-set guard. Do not publish a new unsigned or partially signed manifest. Any future key rotation needs separate owner authorization. Do not use past metadata alone to authenticate a different binary.

## Immutable artifact storage (M29B)

Release candidates live outside Vite's `dist/` output tree and dependency caches in
the gitignored `release-artifacts/` directory, keyed by version and full source
commit:

```
release-artifacts/v<version>/<40-char-source-sha>/
  Movie-Party-v<version>-<sha12>-macos-aarch64.app.zip
  release-provenance.json
  SHA256SUMS
  release-manifest.json
  release-manifest.sig
```

The Vite preservation plugin is no longer part of the build; `pnpm build` can empty
`dist/` without touching release candidates. Existing candidates were migrated
byte-for-byte from `dist/rc/` after streaming SHA-256 verification of source and
destination; the before/after inventory is recorded in
`release-artifacts/migration-ledger.json` and `docs/M29B_REPORT.md`. The migration
tool uses a unique staging directory per run, refuses to overwrite an existing
candidate, verifies both copies before publishing, and only prunes the legacy
`dist/rc/` tree with `--prune-source` after every file is accounted for:

```bash
node scripts/release/artifacts.mjs migrate --from dist/rc \
  --artifact-dir release-artifacts --public-key docs/release-public-key.json \
  --prune-source
node scripts/release/artifacts.mjs verify --artifact-dir release-artifacts \
  --public-key docs/release-public-key.json
```

New macOS app archives are built by `scripts/release/archive-macos.mjs` (used by
`rc-build.yml`): it lists files explicitly so `zip -X -y` never adds `__MACOSX` or
AppleDouble `._*` entries, preserves executable bits and symlinks, verifies the
bundle contents (libmpv, FFmpeg/libass subtitle libraries, deep link, notices,
executable, ad-hoc signature), and refuses to overwrite an existing artifact.

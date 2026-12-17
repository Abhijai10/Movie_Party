# Release integrity — signed metadata and manual updates

Movie Party ships **no automatic updater**. There is no in-app code that
downloads or replaces an executable, and nothing in the app can start a
download on its own. An update is a manual download from the GitHub release
page, and this document describes the metadata that lets a user check what they
downloaded.

## Why there is no automatic updater

An updater that replaces an executable is only safe when the replacement is
verified against a key the app already trusts, and that key has to be mine to
generate and keep out of the repository. Neither this repository nor its CI
holds such a key today, so shipping an updater would mean shipping an
unverifiable executable-replacement path — the exact thing the V1 requirements
forbid. The manual path below is the honest version of the same guarantee: a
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

The manifest is produced by `scripts/release/manifest.mjs` in the
`release-integrity` job of `.github/workflows/release.yml`, which refuses to
publish when the signing key or the public key is missing. A missing key fails
the release; it never silently produces unsigned metadata.

## Verifying a download

With Node 20+ in a checkout of this repository:

```bash
node scripts/release/manifest.mjs verify \
  --manifest release-manifest.json \
  --signature release-manifest.sig \
  --public-key docs/release-public-key.json \
  --assets ./downloads
```

Without Node, in the directory holding the installers and `SHA256SUMS`:

```bash
shasum -a 256 -c SHA256SUMS     # macOS
sha256sum -c SHA256SUMS         # Linux / Git Bash on Windows
```

A mismatch means the file is not the one this project built: do not install it.
A signature that does not verify means the manifest itself was edited or came
from another key.

## Key management

The release keypair was generated on 2026-12-13 for the M22A candidate. Its public
half is committed at `docs/release-public-key.json`; its private half is **not in the
repository** and never will be.

### Public-key tracking policy (MP-122)

Raw `*.pem` files are blocked by the workspace's secret-file guard, and that guard is
not weakened. Instead the verified public half is tracked in one explicitly allowed
format, `docs/release-public-key.json`:

```json
{
  "format": "spki-pem",
  "algorithm": "ed25519",
  "public_key": "-----BEGIN PUBLIC KEY-----\n...",
  "fingerprint_sha256": "f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9"
}
```

`scripts/release/manifest.mjs` accepts either this JSON wrapper or a raw SPKI
`BEGIN PUBLIC KEY` PEM, and refuses any input containing `PRIVATE KEY`, any
non-Ed25519 key, or a JSON fingerprint that disagrees with the key's SPKI SHA-256
digest. This is a public-key format, not a disguise for private material: the
private key stays outside Git under owner control (`.release-keys/` is ignored and
never committed). Verification rejects tampered manifests, substituted artifacts,
unexpected signing keys (including a manifest whose `signing.public_key_sha256`
does not match the verifying key), and malformed metadata.

```
fingerprint (SHA-256 of the SPKI DER): f4ef9d489b172f3a2a60a79eaaa74784eb6b0cba5efe4189e5f78490f412f2e9
```

**Owner custody (one action).** The private key file is at
`.release-keys/release-signing-key.pem` in the owner's working copy — mode 0600 and
ignored by Git (`.release-keys/` in `.gitignore`). Move it into the owner's secret
store (1Password/Vault) and into the repository secret `RELEASE_SIGNING_KEY`
(Settings → Secrets and variables → Actions), then delete the workspace copy:

```bash
mv .release-keys/release-signing-key.pem ~/path/to/secure/store/
rmdir .release-keys 2>/dev/null || true
```

If the key is lost before it reaches the secret store, do not reuse the committed
public key: regenerate a pair, replace `docs/release-public-key.json` in the same
commit as this document's fingerprint, and state the rotation in the release notes.

Generate a keypair once, on a machine you control:

```bash
node scripts/release/manifest.mjs keygen --out ./release-keys \
  --public-json docs/release-public-key.json
```

- `release-keys/release-signing-key.pem` → repository secret
  `RELEASE_SIGNING_KEY` (Settings → Secrets and variables → Actions). Never
  commit it, never paste it into an issue, never put it in CI logs.
- `release-keys/release-public-key.pem` (or the generated JSON file) → commit as
  `docs/release-public-key.json`. The `release-integrity` job verifies with this
  file before uploading, so a manifest signed by any other key fails the job.

The M22A candidate manifest and `SHA256SUMS` were produced and verified locally
with this key; the exact hashes are in `docs/M22A_REPORT.md`. The artifact is not
published, and no key material appears in any commit or log.

The private key is only as safe as the machine and the secret store; it is not
hardware-backed. Treat a lost key as a rotation, not a disaster: generate a new
pair, commit the new public key, update the secret, and state in the release
notes that downloads before that release verify against the previous key.

```bash
node scripts/release/manifest.mjs fingerprint --public-key docs/release-public-key.json
```

Publish the fingerprint in the release notes so a user can confirm they hold the
right key even if they got it from somewhere else.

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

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
| `docs/release-public-key.pem` | The public key the signature is checked against (committed; changes only on rotation) |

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
  --public-key docs/release-public-key.pem \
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
half is committed at `docs/release-public-key.pem`; its private half is **not in the
repository** and never will be.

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
public key: regenerate a pair, replace `docs/release-public-key.pem` in the same
commit as this document's fingerprint, and state the rotation in the release notes.

Generate a keypair once, on a machine you control:

```bash
node scripts/release/manifest.mjs keygen --out ./release-keys
```

- `release-keys/release-signing-key.pem` → repository secret
  `RELEASE_SIGNING_KEY` (Settings → Secrets and variables → Actions). Never
  commit it, never paste it into an issue, never put it in CI logs.
- `release-keys/release-public-key.pem` → commit as
  `docs/release-public-key.pem`. The `release-integrity` job verifies with this
  file before uploading, so a manifest signed by any other key fails the job.

The M22A candidate manifest and `SHA256SUMS` were produced and verified locally
with this key; the exact hashes are in `docs/M22A_REPORT.md`. The artifact is not
published, and no key material appears in any commit or log.

The private key is only as safe as the machine and the secret store; it is not
hardware-backed. Treat a lost key as a rotation, not a disaster: generate a new
pair, commit the new public key, update the secret, and state in the release
notes that downloads before that release verify against the previous key.

```bash
node scripts/release/manifest.mjs fingerprint --public-key docs/release-public-key.pem
```

Publish the fingerprint in the release notes so a user can confirm they hold the
right key even if they got it from somewhere else.

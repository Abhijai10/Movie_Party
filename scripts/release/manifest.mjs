#!/usr/bin/env node
// Release integrity: signed release metadata and verified checksums.
//
//   node scripts/release/manifest.mjs keygen --out <dir>
//   node scripts/release/manifest.mjs create --version 0.9.9 \
//        --artifact macos-aarch64:dist/Movie.Party_0.9.9_aarch64.dmg \
//        --artifact windows-x64:dist/Movie.Party_0.9.9_x64-setup.exe \
//        --out dist [--key <pem>] [--channel beta] [--min-supported 0.9.6]
//   node scripts/release/manifest.mjs verify --manifest dist/release-manifest.json \
//        --signature dist/release-manifest.sig --public-key release-public-key.pem \
//        --assets dist
//   node scripts/release/manifest.mjs fingerprint --public-key release-public-key.pem
//
// Why this exists: Movie Party ships no automatic updater, so an update is a
// manual download. A download link alone cannot tell a user whether the file is
// the one this project built. The manifest names each artifact with its SHA-256
// and size, and an Ed25519 signature over the whole manifest makes the list
// itself unforgeable. Signing keys never touch the repository: CI reads the
// private key from the RELEASE_SIGNING_KEY secret, and the public key ships in
// docs/RELEASE_INTEGRITY.md.
//
// This is NOT code signing. It does not replace macOS notarization or Windows
// Authenticode, which signature authorities must issue. It only proves that a
// file matches the metadata the project signed.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";

const PLATFORMS = new Set(["macos-aarch64", "windows-x64"]);
const SCHEMA = 1;
const PRODUCT = "Movie Party";

function fail(message) {
  console.error(`release-manifest: ${message}`);
  process.exit(1);
}

function usage(message) {
  if (message) console.error(`release-manifest: ${message}`);
  console.error(
    "usage: manifest.mjs keygen --out <dir> | create --version <v> --artifact <platform>:<file>... --out <dir> | verify --manifest <f> --signature <f> --public-key <f> | fingerprint --public-key <f>",
  );
  process.exit(2);
}

function parseArgs(argv) {
  const [command, ...rest] = argv;
  const options = { artifact: [] };
  for (let index = 0; index < rest.length; index += 1) {
    const arg = rest[index];
    if (!arg.startsWith("--")) usage(`unexpected argument '${arg}'`);
    const key = arg.slice(2);
    const value = rest[index + 1];
    if (value === undefined || value.startsWith("--")) usage(`--${key} needs a value`);
    index += 1;
    if (key === "artifact") options.artifact.push(value);
    else options[key] = value;
  }
  return { command, options };
}

function readPem(file) {
  if (!fs.existsSync(file)) fail(`key file not found: ${file}`);
  return fs.readFileSync(file, "utf8");
}

function sha256(buffer) {
  return crypto.createHash("sha256").update(buffer).digest("hex");
}

function fingerprintOf(publicKeyPem) {
  const key = crypto.createPublicKey(publicKeyPem);
  return sha256(key.export({ type: "spki", format: "der" }));
}

/** Sorted-key JSON so the same inputs always produce the same bytes. */
function canonical(value) {
  const sort = (item) => {
    if (Array.isArray(item)) return item.map(sort);
    if (item && typeof item === "object") {
      return Object.fromEntries(
        Object.keys(item)
          .sort()
          .map((key) => [key, sort(item[key])]),
      );
    }
    return item;
  };
  return `${JSON.stringify(sort(value), null, 2)}\n`;
}

function keygen(options) {
  if (!options.out) usage("keygen needs --out <dir>");
  fs.mkdirSync(options.out, { recursive: true });
  const { privateKey, publicKey } = crypto.generateKeyPairSync("ed25519");
  const privatePath = path.join(options.out, "release-signing-key.pem");
  const publicPath = path.join(options.out, "release-public-key.pem");
  fs.writeFileSync(privatePath, privateKey.export({ type: "pkcs8", format: "pem" }), { mode: 0o600 });
  fs.writeFileSync(publicPath, publicKey.export({ type: "spki", format: "pem" }));
  const fingerprint = fingerprintOf(fs.readFileSync(publicPath, "utf8"));
  console.log(`private key: ${privatePath}  (store as the RELEASE_SIGNING_KEY secret; never commit)`);
  console.log(`public key:  ${publicPath}  (commit, and publish in docs/RELEASE_INTEGRITY.md)`);
  console.log(`fingerprint: ${fingerprint}`);
}

function create(options) {
  if (!options.version) usage("create needs --version");
  if (options.artifact.length === 0) usage("create needs at least one --artifact <platform>:<file>");
  if (!options.out) usage("create needs --out <dir>");

  const artifacts = options.artifact.map((entry) => {
    const separator = entry.indexOf(":");
    if (separator === -1) usage(`--artifact needs <platform>:<file>, got '${entry}'`);
    const platform = entry.slice(0, separator);
    const file = entry.slice(separator + 1);
    if (!PLATFORMS.has(platform)) {
      fail(`unknown platform '${platform}'; expected one of ${[...PLATFORMS].join(", ")}`);
    }
    if (!fs.existsSync(file)) fail(`artifact not found: ${file}`);
    const bytes = fs.readFileSync(file);
    if (bytes.length === 0) fail(`artifact is empty: ${file}`);
    return {
      name: path.basename(file),
      platform,
      size: bytes.length,
      sha256: sha256(bytes),
    };
  });

  if (new Set(artifacts.map((a) => a.platform)).size !== artifacts.length) {
    fail("two artifacts claim the same platform; one platform builds one artifact");
  }

  const keyPath = options.key ?? process.env.RELEASE_SIGNING_KEY_FILE;
  if (!keyPath) {
    fail(
      "no signing key: pass --key <pem> or set RELEASE_SIGNING_KEY_FILE. An unsigned manifest is refused, " +
        "because a manifest nobody signed proves nothing about who produced it.",
    );
  }

  const privateKeyPem = readPem(keyPath);
  const signingKey = crypto.createPrivateKey(privateKeyPem);
  const manifest = {
    schema: SCHEMA,
    product: PRODUCT,
    version: options.version.replace(/^v/, ""),
    channel: options.channel ?? "beta",
    released_at: options["released-at"] ?? new Date().toISOString(),
    minimum_supported: options["min-supported"] ?? null,
    notes_url: options["notes-url"] ?? null,
    artifacts,
    signing: {
      algorithm: "ed25519",
      public_key_sha256: sha256(
        crypto.createPublicKey(signingKey).export({ type: "spki", format: "der" }),
      ),
    },
  };

  const bytes = Buffer.from(canonical(manifest), "utf8");
  const signature = crypto.sign(null, bytes, signingKey);

  fs.mkdirSync(options.out, { recursive: true });
  const manifestPath = path.join(options.out, "release-manifest.json");
  const signaturePath = path.join(options.out, "release-manifest.sig");
  fs.writeFileSync(manifestPath, bytes);
  fs.writeFileSync(signaturePath, `${signature.toString("base64")}\n`);
  console.log(`manifest:  ${manifestPath}`);
  console.log(`signature: ${signaturePath}`);
  console.log(`signed ${artifacts.length} artifact(s) for ${manifest.product} ${manifest.version}`);
}

function verify(options) {
  if (!options.manifest) usage("verify needs --manifest");
  if (!options.signature) usage("verify needs --signature");
  if (!options["public-key"]) usage("verify needs --public-key");

  const bytes = fs.readFileSync(options.manifest);
  const signature = Buffer.from(fs.readFileSync(options.signature, "utf8").trim(), "base64");
  const publicKey = crypto.createPublicKey(readPem(options["public-key"]));

  if (!crypto.verify(null, bytes, publicKey, signature)) {
    fail("signature does not match the manifest: it was not produced by this signing key, or it was edited");
  }
  console.log(`signature ok (${fingerprintOf(readPem(options["public-key"]))})`);

  let manifest;
  try {
    manifest = JSON.parse(bytes.toString("utf8"));
  } catch {
    fail("manifest is not valid JSON");
  }
  if (manifest.schema !== SCHEMA) fail(`unsupported manifest schema ${manifest.schema}`);

  const assets = options.assets ?? path.dirname(options.manifest);
  const problems = [];
  for (const artifact of manifest.artifacts ?? []) {
    const file = path.join(assets, artifact.name);
    if (!fs.existsSync(file)) {
      problems.push(`${artifact.name}: missing from ${assets}`);
      continue;
    }
    const data = fs.readFileSync(file);
    if (data.length !== artifact.size) {
      problems.push(`${artifact.name}: ${data.length} bytes, manifest says ${artifact.size}`);
      continue;
    }
    const digest = sha256(data);
    if (digest !== artifact.sha256) {
      problems.push(`${artifact.name}: sha256 ${digest} does not match ${artifact.sha256}`);
      continue;
    }
    console.log(`ok ${artifact.platform.padEnd(14)} ${artifact.name}  ${digest}`);
  }
  if (problems.length) fail(`artifact mismatch:\n  ${problems.join("\n  ")}`);
  console.log(`verified ${manifest.product} ${manifest.version} (${manifest.artifacts.length} artifact(s))`);
}

function fingerprint(options) {
  if (!options["public-key"]) usage("fingerprint needs --public-key");
  console.log(fingerprintOf(readPem(options["public-key"])));
}

const { command, options } = parseArgs(process.argv.slice(2));
switch (command) {
  case "keygen":
    keygen(options);
    break;
  case "create":
    create(options);
    break;
  case "verify":
    verify(options);
    break;
  case "fingerprint":
    fingerprint(options);
    break;
  default:
    usage(command ? `unknown command '${command}'` : undefined);
}

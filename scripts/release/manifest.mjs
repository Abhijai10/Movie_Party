#!/usr/bin/env node
// Release integrity: signed release metadata and verified checksums.
//
//   node scripts/release/manifest.mjs keygen --out <dir>
//   node scripts/release/manifest.mjs create --version 0.9.9 \
//        --artifact macos-aarch64:release-artifacts/.../Movie-Party-0.9.9-....app.zip \
//        --artifact windows-x64:release-artifacts/.../Movie-Party-0.9.9-....exe \
//        --out <dir> [--key <pem>] [--channel beta] [--min-supported 0.9.6]
//   node scripts/release/manifest.mjs verify --manifest <f> \
//        --signature <f> --public-key docs/release-public-key.json --assets <dir>
//   node scripts/release/manifest.mjs fingerprint --public-key docs/release-public-key.json
//
// Why this exists: Movie Party ships no automatic updater, so an update is a
// manual download. A download link alone cannot tell a user whether the file is
// the one this project built. The manifest names each artifact with its SHA-256
// and size, and an Ed25519 signature over the whole manifest makes the list
// itself unforgeable. Signing keys never touch the repository: only the owner signs on their own trusted machine; the verified public key
// is tracked in docs/release-public-key.json.
//
// Public-key tracking policy (MP-122): only an SPKI public key is accepted,
// either as a raw "BEGIN PUBLIC KEY" PEM or inside the explicitly allowed JSON
// wrapper written by `keygen --public-json`. Private key blocks are refused
// outright. The JSON wrapper is not a disguise: it records format, algorithm,
// the verbatim SPKI PEM and the fingerprint that must match.
//
// This is NOT code signing. It does not replace macOS notarization or Windows
// Authenticode, which signature authorities must issue. It only proves that a
// file matches the metadata the project signed.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const PLATFORMS = new Set(["macos-aarch64", "windows-x64"]);
const SCHEMA = 1;
const PRODUCT = "Movie Party";
const VERSION_PATTERN = /^\d+\.\d+\.\d+(?:[-+][0-9A-Za-z.-]+)?$/;
const ARTIFACT_NAME_PATTERN = /^[A-Za-z0-9][A-Za-z0-9._-]{0,127}$/;
const SHA256_PATTERN = /^[0-9a-f]{64}$/;
const RESERVED_ARTIFACT_NAMES = new Set([
  "release-manifest.json",
  "release-manifest.sig",
  "SHA256SUMS",
  "SHA256SUMS.txt",
  "release-provenance.json",
  "release-package-evidence.json",
]);

export class ManifestError extends Error {}
export class UsageError extends Error {}

function fail(message) {
  throw new ManifestError(message);
}

function usage(message) {
  if (message) console.error(`release-manifest: ${message}`);
  console.error(
    "usage: manifest.mjs keygen --out <dir> [--public-json <file>] | create --version <v> --artifact <platform>:<file>... --out <dir> | verify --manifest <f> --signature <f> --public-key <f> [--assets <dir>] | fingerprint --public-key <f>",
  );
  throw new UsageError(message ?? "usage");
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

function sha256(buffer) {
  return crypto.createHash("sha256").update(buffer).digest("hex");
}

/** Streaming SHA-256 so multi-hundred-megabyte artifacts never sit in memory. */
export function hashFile(file) {
  return new Promise((resolve, reject) => {
    const hash = crypto.createHash("sha256");
    let size = 0;
    const stream = fs.createReadStream(file);
    stream.on("data", (chunk) => {
      size += chunk.length;
      hash.update(chunk);
    });
    stream.on("error", reject);
    stream.on("end", () => resolve({ size, sha256: hash.digest("hex") }));
  });
}

export function fingerprintOf(publicKeyPem) {
  const key = crypto.createPublicKey(publicKeyPem);
  return sha256(key.export({ type: "spki", format: "der" }));
}

function assertPublicKeyPem(pem, label) {
  if (typeof pem !== "string") fail(`${label} does not contain a public key string`);
  if (/PRIVATE KEY/i.test(pem)) {
    fail(`${label} contains private key material; only an SPKI public key may be tracked or verified`);
  }
  const trimmed = pem.trim();
  if (
    !trimmed.startsWith("-----BEGIN PUBLIC KEY-----") ||
    !trimmed.endsWith("-----END PUBLIC KEY-----")
  ) {
    fail(`${label} is not an SPKI public key PEM`);
  }
  let key;
  try {
    key = crypto.createPublicKey(trimmed);
  } catch {
    fail(`${label} is not a valid public key`);
  }
  if (key.asymmetricKeyType !== "ed25519") {
    fail(`${label} must be an Ed25519 public key, got ${key.asymmetricKeyType ?? "unknown"}`);
  }
  return trimmed;
}

/**
 * Read an SPKI public key from either a raw PEM file or the explicitly allowed
 * public-key JSON wrapper. Never accepts private key blocks.
 */
export function readPublicKey(file) {
  if (!file || !fs.existsSync(file)) fail(`key file not found: ${file}`);
  const raw = fs.readFileSync(file, "utf8");
  let pem = raw;
  let declaredFingerprint = null;
  if (raw.trimStart().startsWith("{")) {
    let doc;
    try {
      doc = JSON.parse(raw);
    } catch {
      fail(`public key file is not valid JSON: ${file}`);
    }
    if (!doc || typeof doc !== "object" || Array.isArray(doc)) {
      fail(`public key JSON must be an object: ${file}`);
    }
    if (doc.format !== "spki-pem") fail(`public key JSON format must be "spki-pem"`);
    if (doc.algorithm !== "ed25519") fail(`public key JSON algorithm must be "ed25519"`);
    pem = assertPublicKeyPem(doc.public_key, `public key JSON ${file}`);
    if (typeof doc.fingerprint_sha256 !== "string" || !SHA256_PATTERN.test(doc.fingerprint_sha256)) {
      fail(`public key JSON must declare a lowercase SHA-256 fingerprint`);
    }
    declaredFingerprint = doc.fingerprint_sha256;
  } else {
    pem = assertPublicKeyPem(raw, `public key file ${file}`);
  }
  const fingerprint = fingerprintOf(pem);
  if (declaredFingerprint !== null && declaredFingerprint !== fingerprint) {
    fail(
      `public key fingerprint mismatch: JSON declares ${declaredFingerprint}, key is ${fingerprint}`,
    );
  }
  return { pem, fingerprint };
}

function readPem(file) {
  if (!fs.existsSync(file)) fail(`key file not found: ${file}`);
  return fs.readFileSync(file, "utf8");
}

/** Sorted-key JSON so the same inputs always produce the same bytes. */
export function canonical(value) {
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

export function normalizeVersion(value) {
  if (typeof value !== "string") fail("version must be a string");
  const version = value.replace(/^v/, "");
  if (!VERSION_PATTERN.test(version)) fail(`malformed version '${value}'`);
  return version;
}

/**
 * Validate signed metadata structure before trusting any field. Returns nothing;
 * throws ManifestError naming the first problem.
 */
export function validateManifest(manifest, { publicKeyFingerprint } = {}) {
  if (!manifest || typeof manifest !== "object" || Array.isArray(manifest)) {
    fail("manifest must be a JSON object");
  }
  if (manifest.schema !== SCHEMA) fail(`unsupported manifest schema ${String(manifest.schema)}`);
  if (manifest.product !== PRODUCT) fail(`unexpected product ${JSON.stringify(manifest.product)}`);
  normalizeVersion(manifest.version);
  if (typeof manifest.channel !== "string" || manifest.channel.length === 0) {
    fail("manifest channel must be a non-empty string");
  }
  if (typeof manifest.released_at !== "string" || Number.isNaN(Date.parse(manifest.released_at))) {
    fail("manifest released_at must be an ISO-8601 timestamp");
  }
  if (manifest.minimum_supported !== null) {
    normalizeVersion(manifest.minimum_supported);
  }
  if (manifest.notes_url !== null) {
    if (typeof manifest.notes_url !== "string") fail("manifest notes_url must be null or a URL");
    let url;
    try {
      url = new URL(manifest.notes_url);
    } catch {
      fail("manifest notes_url is not a valid URL");
    }
    if (url.protocol !== "https:" && url.protocol !== "http:") {
      fail("manifest notes_url must use http or https");
    }
  }
  if (!Array.isArray(manifest.artifacts) || manifest.artifacts.length === 0) {
    fail("manifest must list at least one artifact");
  }
  const seenPlatforms = new Set();
  const seenNames = new Set();
  for (const artifact of manifest.artifacts) {
    if (!artifact || typeof artifact !== "object" || Array.isArray(artifact)) {
      fail("manifest artifact entry must be an object");
    }
    if (typeof artifact.name !== "string" || !ARTIFACT_NAME_PATTERN.test(artifact.name)) {
      fail(`malformed artifact name ${JSON.stringify(artifact.name)}`);
    }
    if (path.basename(artifact.name) !== artifact.name) {
      fail(`artifact name must be a bare filename: ${artifact.name}`);
    }
    if (RESERVED_ARTIFACT_NAMES.has(artifact.name)) {
      fail(`artifact name collides with release metadata: ${artifact.name}`);
    }
    if (!PLATFORMS.has(artifact.platform)) {
      fail(`unknown platform '${String(artifact.platform)}'`);
    }
    if (seenPlatforms.has(artifact.platform)) {
      fail(`two artifacts claim the same platform '${artifact.platform}'`);
    }
    if (seenNames.has(artifact.name)) fail(`duplicate artifact name '${artifact.name}'`);
    seenPlatforms.add(artifact.platform);
    seenNames.add(artifact.name);
    if (!Number.isInteger(artifact.size) || artifact.size <= 0) {
      fail(`artifact ${artifact.name} has invalid size`);
    }
    if (typeof artifact.sha256 !== "string" || !SHA256_PATTERN.test(artifact.sha256)) {
      fail(`artifact ${artifact.name} has malformed sha256`);
    }
  }
  const exactFields = ["source_sha","protocol","package_evidence_sha256"];
  if (exactFields.some(key => Object.hasOwn(manifest,key))) {
    if (!/^[0-9a-f]{40}$/.test(manifest.source_sha) ||
        !/^\d+\.\d+$/.test(manifest.protocol) ||
        !SHA256_PATTERN.test(manifest.package_evidence_sha256))
      fail("Incomplete or malformed exact-source package identity");
  }
  const signing = manifest.signing;
  if (!signing || typeof signing !== "object" || Array.isArray(signing)) {
    fail("manifest signing block is missing");
  }
  if (signing.algorithm !== "ed25519") {
    fail(`manifest signing algorithm must be ed25519, got ${String(signing.algorithm)}`);
  }
  if (
    typeof signing.public_key_sha256 !== "string" ||
    !SHA256_PATTERN.test(signing.public_key_sha256)
  ) {
    fail("manifest signing.public_key_sha256 is malformed");
  }
  if (publicKeyFingerprint && signing.public_key_sha256 !== publicKeyFingerprint) {
    fail(
      `manifest was signed for key ${signing.public_key_sha256}, but the verifying key is ${publicKeyFingerprint}`,
    );
  }
}

export function keygen(options) {
  if (!options.out) usage("keygen needs --out <dir>");
  fs.mkdirSync(options.out, { recursive: true });
  const { privateKey, publicKey } = crypto.generateKeyPairSync("ed25519");
  const privatePath = path.join(options.out, "release-signing-key.pem");
  const publicPath = path.join(options.out, "release-public-key.pem");
  const privatePem = privateKey.export({ type: "pkcs8", format: "pem" }).toString();
  const publicPem = publicKey.export({ type: "spki", format: "pem" }).toString();
  fs.writeFileSync(privatePath, privatePem, { mode: 0o600 });
  fs.writeFileSync(publicPath, publicPem);
  const fingerprint = fingerprintOf(publicPem);
  console.log(`private key: ${privatePath}  (store as the RELEASE_SIGNING_KEY secret; never commit)`);
  console.log(`public key:  ${publicPath}  (track as docs/release-public-key.json)`);
  console.log(`fingerprint: ${fingerprint}`);
  if (options["public-json"]) {
    const doc = {
      format: "spki-pem",
      algorithm: "ed25519",
      public_key: publicPem,
      fingerprint_sha256: fingerprint,
    };
    fs.mkdirSync(path.dirname(options["public-json"]), { recursive: true });
    fs.writeFileSync(options["public-json"], `${JSON.stringify(doc, null, 2)}\n`);
    console.log(`public key JSON: ${options["public-json"]}`);
  }
}

export async function create(options) {
  if (!options.version) usage("create needs --version");
  if (options.artifact.length === 0) usage("create needs at least one --artifact <platform>:<file>");
  if (!options.out) usage("create needs --out <dir>");
  const version = normalizeVersion(options.version);

  const artifacts = [];
  for (const entry of options.artifact) {
    const separator = entry.indexOf(":");
    if (separator === -1) usage(`--artifact needs <platform>:<file>, got '${entry}'`);
    const platform = entry.slice(0, separator);
    const file = entry.slice(separator + 1);
    if (!PLATFORMS.has(platform)) {
      fail(`unknown platform '${platform}'; expected one of ${[...PLATFORMS].join(", ")}`);
    }
    if (!fs.existsSync(file)) fail(`artifact not found: ${file}`);
    const stat = fs.statSync(file);
    if (!stat.isFile()) fail(`artifact is not a regular file: ${file}`);
    if (stat.size === 0) fail(`artifact is empty: ${file}`);
    const digest = await hashFile(file);
    artifacts.push({
      name: path.basename(file),
      platform,
      size: digest.size,
      sha256: digest.sha256,
    });
  }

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
  if (!/PRIVATE KEY/.test(privateKeyPem)) {
    fail("signing key file does not contain a private key");
  }
  let signingKey;
  try {
    signingKey = crypto.createPrivateKey(privateKeyPem);
  } catch {
    fail(`signing key is not a valid private key: ${keyPath}`);
  }
  const manifest = {
    schema: SCHEMA,
    product: PRODUCT,
    version,
    channel: options.channel ?? "beta",
    released_at: options["released-at"] ?? new Date().toISOString(),
    minimum_supported: options["min-supported"] ? normalizeVersion(options["min-supported"]) : null,
    notes_url: options["notes-url"] ?? null,
    artifacts,
    signing: {
      algorithm: "ed25519",
      public_key_sha256: sha256(
        crypto.createPublicKey(signingKey).export({ type: "spki", format: "der" }),
      ),
    },
  };
  if (options["source-sha"] || options.protocol || options.evidence) {
    if (!options["source-sha"] || !options.protocol || !options.evidence)
      fail("Exact-source signing requires source, protocol and package evidence");
    if (path.basename(options.evidence) !== "release-package-evidence.json")
      fail("Package evidence has the wrong canonical filename");
    manifest.source_sha=options["source-sha"];
    manifest.protocol=options.protocol;
    manifest.package_evidence_sha256=(await hashFile(options.evidence)).sha256;
  }
  validateManifest(manifest, { publicKeyFingerprint: manifest.signing.public_key_sha256 });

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

function decodeSignature(file) {
  if (!fs.existsSync(file)) fail(`signature file not found: ${file}`);
  const raw = fs.readFileSync(file, "utf8").trim();
  if (!/^[A-Za-z0-9+/]+={0,2}$/.test(raw)) fail("signature is not valid base64");
  return Buffer.from(raw, "base64");
}

export async function verifyRelease({
  manifestPath,
  signaturePath,
  publicKeyPath,
  assetsDir,
  log = console.log,
}) {
  const bytes = fs.readFileSync(manifestPath);
  const signature = decodeSignature(signaturePath);
  const { pem, fingerprint } = readPublicKey(publicKeyPath);
  const publicKey = crypto.createPublicKey(pem);

  if (!crypto.verify(null, bytes, publicKey, signature)) {
    fail("signature does not match the manifest: it was not produced by this signing key, or it was edited");
  }
  log(`signature ok (${fingerprint})`);

  let manifest;
  try {
    manifest = JSON.parse(bytes.toString("utf8"));
  } catch {
    fail("manifest is not valid JSON");
  }
  validateManifest(manifest, { publicKeyFingerprint: fingerprint });

  const assets = assetsDir ?? path.dirname(manifestPath);
  const problems = [];
  if (manifest.package_evidence_sha256) {
    const evidence=path.join(assets,"release-package-evidence.json");
    if (!fs.existsSync(evidence)||!fs.lstatSync(evidence).isFile()||
        (await hashFile(evidence)).sha256!==manifest.package_evidence_sha256)
      problems.push("Exact package evidence is missing, nonregular, or mismatched");
  }
  for (const artifact of manifest.artifacts) {
    const file = path.join(assets, artifact.name);
    let stat;
    try {
      stat = fs.lstatSync(file);
    } catch {
      problems.push(`${artifact.name}: missing from ${assets}`);
      continue;
    }
    if (!stat.isFile()) {
      problems.push(`${artifact.name}: not a regular file`);
      continue;
    }
    if (stat.size !== artifact.size) {
      problems.push(`${artifact.name}: ${stat.size} bytes, manifest says ${artifact.size}`);
      continue;
    }
    const digest = await hashFile(file);
    if (digest.sha256 !== artifact.sha256) {
      problems.push(`${artifact.name}: sha256 ${digest.sha256} does not match ${artifact.sha256}`);
      continue;
    }
    log(`ok ${artifact.platform.padEnd(14)} ${artifact.name}  ${digest.sha256}`);
  }
  if (problems.length) fail(`artifact mismatch:\n  ${problems.join("\n  ")}`);
  log(`verified ${manifest.product} ${manifest.version} (${manifest.artifacts.length} artifact(s))`);
  return { manifest, fingerprint };
}

export async function verify(options) {
  if (!options.manifest) usage("verify needs --manifest");
  if (!options.signature) usage("verify needs --signature");
  if (!options["public-key"]) usage("verify needs --public-key");
  return verifyRelease({
    manifestPath: options.manifest,
    signaturePath: options.signature,
    publicKeyPath: options["public-key"],
    assetsDir: options.assets,
  });
}

export function fingerprint(options) {
  if (!options["public-key"]) usage("fingerprint needs --public-key");
  const { fingerprint: value } = readPublicKey(options["public-key"]);
  console.log(value);
  return value;
}

async function main() {
  const { command, options } = parseArgs(process.argv.slice(2));
  switch (command) {
    case "keygen":
      keygen(options);
      break;
    case "create":
      await create(options);
      break;
    case "verify":
      await verify(options);
      break;
    case "fingerprint":
      fingerprint(options);
      break;
    default:
      usage(command ? `unknown command '${command}'` : undefined);
  }
}

const invokedPath = process.argv[1] ? path.resolve(process.argv[1]) : "";
if (invokedPath === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    if (error instanceof UsageError) process.exit(2);
    if (error instanceof ManifestError) {
      console.error(`release-manifest: ${error.message}`);
      process.exit(1);
    }
    console.error(error);
    process.exit(1);
  });
}

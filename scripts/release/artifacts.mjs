#!/usr/bin/env node
// Immutable release-artifact storage and migration.
//
//   node scripts/release/artifacts.mjs migrate --from dist/rc \
//        --artifact-dir release-artifacts --public-key docs/release-public-key.json \
//        [--prune-source]
//   node scripts/release/artifacts.mjs verify --artifact-dir release-artifacts \
//        --public-key docs/release-public-key.json
//
// Artifacts live outside Vite's dist/ output tree and dependency caches in a
// gitignored directory, keyed by version and full source commit:
//
//   release-artifacts/v<version>/<40-char-source-sha>/<artifact files>
//
// Every migration copies into a unique staging directory, verifies the copied
// bytes before publishing, refuses to overwrite an existing candidate, and
// never deletes the source unless --prune-source is passed and every source
// file is accounted for in a verified destination.

import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { ManifestError, hashFile, normalizeVersion, verifyRelease } from "./manifest.mjs";

class ArtifactError extends Error {}
class UsageError extends Error {}

function fail(message) {
  throw new ArtifactError(message);
}

function usage(message) {
  if (message) console.error(`release-artifacts: ${message}`);
  console.error(
    "usage: artifacts.mjs migrate --from <dir> --artifact-dir <dir> [--public-key <file>] [--prune-source] | verify --artifact-dir <dir> [--public-key <file>]",
  );
  throw new UsageError(message ?? "usage");
}

function parseArgs(argv) {
  const [command, ...rest] = argv;
  const options = {};
  const booleanFlags = new Set(["prune-source", "json", "help"]);
  for (let index = 0; index < rest.length; index += 1) {
    const arg = rest[index];
    if (!arg.startsWith("--")) usage(`unexpected argument '${arg}'`);
    const key = arg.slice(2);
    if (booleanFlags.has(key)) {
      options[key] = true;
      continue;
    }
    const value = rest[index + 1];
    if (value === undefined || value.startsWith("--")) usage(`--${key} needs a value`);
    index += 1;
    options[key] = value;
  }
  return { command, options };
}

const LEGACY_CANDIDATES = [
  {
    label: "m22a",
    subdir: ".",
    sourceSha: "0b903f9c3055268d60dc2c45a476be0c18e3e3e9",
  },
  {
    label: "m24a",
    subdir: "m24a",
    sourceSha: "2f1ffbfe98b393a292ddacc62a0916cf5499c3d9",
  },
  {
    label: "m26b",
    subdir: "m26b",
    sourceSha: "6532516f028f2f4caa93854fa0d2000a07bdc1bf",
  },
];

const SHA_SOURCE = /^[0-9a-f]{40}$/;

export function artifactDirectory({ artifactDir, version, sourceSha }) {
  if (typeof sourceSha !== "string" || !SHA_SOURCE.test(sourceSha)) {
    fail(`source SHA must be 40 lowercase hex characters, got '${String(sourceSha)}'`);
  }
  const normalized = normalizeVersion(version);
  return path.join(artifactDir, `v${normalized}`, sourceSha);
}

function toPosix(relative) {
  return relative.split(path.sep).join("/");
}

/** Stream-hash every file under a directory, returning a sorted inventory. */
export async function inventoryDirectory(dir, { recursive = true } = {}) {
  const files = [];
  const walk = async (current, depth) => {
    const entries = fs.readdirSync(current, { withFileTypes: true });
    entries.sort((a, b) => a.name.localeCompare(b.name));
    for (const entry of entries) {
      const full = path.join(current, entry.name);
      const relative = toPosix(path.relative(dir, full));
      if (entry.isDirectory()) {
        if (recursive || depth > 0) walk(full, depth + 1);
        continue;
      }
      if (entry.isSymbolicLink()) {
        const target = fs.readlinkSync(full);
        const stat = fs.statSync(full);
        files.push({
          path: relative,
          size: stat.size,
          sha256: null,
          symlink: target,
        });
        continue;
      }
      if (!entry.isFile()) fail(`unsupported file type at ${full}`);
      const digest = await hashFile(full);
      files.push({ path: relative, size: digest.size, sha256: digest.sha256 });
    }
  };
  await walk(dir, 0);
  files.sort((a, b) => a.path.localeCompare(b.path));
  return files;
}

function compareInventories(expected, actual, label) {
  if (expected.length !== actual.length) {
    fail(`${label}: expected ${expected.length} file(s), found ${actual.length}`);
  }
  for (let index = 0; index < expected.length; index += 1) {
    const left = expected[index];
    const right = actual[index];
    if (
      left.path !== right.path ||
      left.size !== right.size ||
      left.sha256 !== right.sha256 ||
      (left.symlink ?? null) !== (right.symlink ?? null)
    ) {
      fail(
        `${label}: mismatch at ${left.path} (expected ${left.size} bytes ${left.sha256}, got ${right.path} ${right.size} bytes ${right.sha256})`,
      );
    }
  }
}

export function parseSha256Sums(text, label) {
  const entries = [];
  for (const [lineIndex, rawLine] of text.split(/\r?\n/).entries()) {
    const line = rawLine.trim();
    if (!line || line.startsWith("#")) continue;
    const match = /^([0-9a-fA-F]{64})\s+\*?(.+)$/.exec(line);
    if (!match) fail(`${label}: malformed line ${lineIndex + 1}: ${rawLine}`);
    entries.push({ digest: match[1].toLowerCase(), target: match[2].trim() });
  }
  if (entries.length === 0) fail(`${label}: checksum file is empty`);
  const seen = new Set();
  for (const entry of entries) {
    if (seen.has(entry.target)) fail(`${label}: duplicate checksum entry ${entry.target}`);
    seen.add(entry.target);
  }
  return entries;
}

/** Verify SHA256SUMS against the streamed inventory without re-reading bytes. */
export function verifySha256Sums(dir, inventory, label = dir) {
  const sumsPath = path.join(dir, "SHA256SUMS");
  if (!fs.existsSync(sumsPath)) fail(`${label}: SHA256SUMS is missing`);
  const entries = parseSha256Sums(fs.readFileSync(sumsPath, "utf8"), `${label}/SHA256SUMS`);
  const byPath = new Map(inventory.map((file) => [file.path, file]));
  for (const entry of entries) {
    let relative;
    if (path.isAbsolute(entry.target)) {
      relative = path.basename(entry.target);
    } else {
      relative = toPosix(entry.target).replace(/^\.\//, "");
    }
    let file = byPath.get(relative);
    if (!file && !relative.includes("/")) {
      const matches = inventory.filter((candidate) => path.basename(candidate.path) === relative);
      if (matches.length === 1) file = matches[0];
    }
    if (!file) fail(`${label}/SHA256SUMS names a file that is not present: ${entry.target}`);
    if (file.sha256 !== entry.digest) {
      fail(
        `${label}/SHA256SUMS digest mismatch for ${entry.target}: file is ${file.sha256}, checksum says ${entry.digest}`,
      );
    }
  }
}

async function verifyCandidate(dir, { publicKeyPath, log = () => {}, recursive = true } = {}) {
  const manifestPath = path.join(dir, "release-manifest.json");
  const signaturePath = path.join(dir, "release-manifest.sig");
  if (!fs.existsSync(manifestPath)) fail(`${dir}: release-manifest.json is missing`);
  if (!fs.existsSync(signaturePath)) fail(`${dir}: release-manifest.sig is missing`);
  const { manifest } = await verifyRelease({
    manifestPath,
    signaturePath,
    publicKeyPath,
    assetsDir: dir,
    log,
  });
  const inventory = await inventoryDirectory(dir, { recursive });
  verifySha256Sums(dir, inventory, dir);
  return { manifest, inventory };
}

function copyFiles(sourceDir, targetDir, inventory) {
  fs.mkdirSync(targetDir, { recursive: true });
  for (const file of inventory) {
    const from = path.join(sourceDir, file.path);
    const to = path.join(targetDir, file.path);
    fs.mkdirSync(path.dirname(to), { recursive: true });
    if (file.symlink !== undefined) {
      fs.symlinkSync(file.symlink, to);
    } else {
      fs.copyFileSync(from, to);
      fs.chmodSync(to, fs.statSync(from).mode & 0o777);
    }
  }
}

function readLedger(artifactDir) {
  const ledgerPath = path.join(artifactDir, "migration-ledger.json");
  if (!fs.existsSync(ledgerPath)) return { schema: 1, candidates: [] };
  try {
    const ledger = JSON.parse(fs.readFileSync(ledgerPath, "utf8"));
    if (!ledger || ledger.schema !== 1 || !Array.isArray(ledger.candidates)) {
      fail(`${ledgerPath}: malformed migration ledger`);
    }
    return ledger;
  } catch (error) {
    if (error instanceof ArtifactError) throw error;
    fail(`${ledgerPath}: not valid JSON`);
  }
}

function writeLedger(artifactDir, ledger) {
  const ledgerPath = path.join(artifactDir, "migration-ledger.json");
  const stagingDir = path.join(artifactDir, ".staging");
  fs.mkdirSync(stagingDir, { recursive: true });
  const temp = fs.mkdtempSync(path.join(stagingDir, "ledger-"));
  const tempFile = path.join(temp, "migration-ledger.json");
  fs.writeFileSync(tempFile, `${JSON.stringify(ledger, null, 2)}\n`);
  fs.renameSync(tempFile, ledgerPath);
  fs.rmSync(temp, { recursive: true, force: true });
}

function allSourceFiles(dir) {
  const result = [];
  const walk = (current) => {
    for (const entry of fs.readdirSync(current, { withFileTypes: true }).sort((a, b) => a.name.localeCompare(b.name))) {
      const full = path.join(current, entry.name);
      if (entry.isDirectory()) walk(full);
      else result.push(toPosix(path.relative(dir, full)));
    }
  };
  walk(dir);
  return result;
}

/**
 * Copy legacy dist/rc candidates into the immutable store, verify source and
 * destination hashes, and record the before/after inventory in a ledger.
 */
export async function migrateLegacy({
  fromDir,
  artifactDir,
  publicKeyPath,
  pruneSource = false,
  log = console.log,
}) {
  if (!fs.existsSync(fromDir)) fail(`source directory not found: ${fromDir}`);
  fs.mkdirSync(artifactDir, { recursive: true });
  fs.mkdirSync(path.join(artifactDir, ".staging"), { recursive: true });

  const ledger = readLedger(artifactDir);
  const results = [];
  const knownSourceFiles = new Set();

  for (const candidate of LEGACY_CANDIDATES) {
    const sourceDir = candidate.subdir === "." ? fromDir : path.join(fromDir, candidate.subdir);
    if (!fs.existsSync(sourceDir)) fail(`legacy candidate '${candidate.label}' not found at ${sourceDir}`);
    const recursive = candidate.subdir !== ".";
    const before = await inventoryDirectory(sourceDir, { recursive });
    if (before.length === 0) fail(`${sourceDir}: no candidate files found`);
    for (const file of before) {
      knownSourceFiles.add(toPosix(path.relative(fromDir, path.join(sourceDir, file.path))));
    }

    // Verify the source before any copy: manifest signature, artifacts, checksums.
    const sourceVerified = await verifyCandidate(sourceDir, { publicKeyPath, recursive });
    const version = normalizeVersion(sourceVerified.manifest.version);
    const destination = artifactDirectory({ artifactDir, version, sourceSha: candidate.sourceSha });
    let status = "migrated";
    let after;

    if (fs.existsSync(destination)) {
      const existing = await inventoryDirectory(destination, { recursive: true });
      compareInventories(before, existing, `${candidate.label} existing destination`);
      await verifyCandidate(destination, { publicKeyPath });
      after = existing;
      status = "already-present";
    } else {
      const stageParent = fs.mkdtempSync(path.join(artifactDir, ".staging", `${candidate.label}-`));
      try {
        const stageCandidate = path.join(stageParent, "candidate");
        copyFiles(sourceDir, stageCandidate, before);
        const staged = await inventoryDirectory(stageCandidate, { recursive: true });
        compareInventories(before, staged, `${candidate.label} staged copy`);
        await verifyCandidate(stageCandidate, { publicKeyPath });

        fs.mkdirSync(path.dirname(destination), { recursive: true });
        try {
          fs.renameSync(stageCandidate, destination);
        } catch (error) {
          if (!fs.existsSync(destination)) throw error;
          const raced = await inventoryDirectory(destination, { recursive: true });
          compareInventories(before, raced, `${candidate.label} destination after concurrent migration`);
          await verifyCandidate(destination, { publicKeyPath });
          status = "already-present";
        }
        after = await inventoryDirectory(destination, { recursive: true });
        compareInventories(before, after, `${candidate.label} published copy`);
        await verifyCandidate(destination, { publicKeyPath });
      } finally {
        if (fs.existsSync(stageParent)) fs.rmSync(stageParent, { recursive: true, force: true });
      }
    }

    compareInventories(sourceVerified.inventory, after, `${candidate.label} before/after inventory`);
    const entry = {
      label: candidate.label,
      version,
      source_sha: candidate.sourceSha,
      source: toPosix(path.relative(process.cwd(), sourceDir)),
      destination: toPosix(path.relative(process.cwd(), destination)),
      status,
      verified_before: true,
      verified_after: true,
      files: after,
      verified_at: new Date().toISOString(),
    };
    const existingIndex = ledger.candidates.findIndex(
      (item) => item.source_sha === entry.source_sha && item.destination === entry.destination,
    );
    if (existingIndex === -1) ledger.candidates.push(entry);
    else ledger.candidates[existingIndex] = entry;
    results.push(entry);
    log(
      `${status}: ${candidate.label} ${version} ${candidate.sourceSha.slice(0, 12)} -> ${entry.destination} (${after.length} file(s))`,
    );
  }

  writeLedger(artifactDir, ledger);

  if (pruneSource) {
    const present = allSourceFiles(fromDir);
    const unknown = present.filter((file) => !knownSourceFiles.has(file));
    if (unknown.length > 0) {
      fail(`refusing to prune ${fromDir}: unaccounted file(s): ${unknown.join(", ")}`);
    }
    for (const result of results) {
      if (!fs.existsSync(path.join(result.destination))) {
        fail(`refusing to prune ${fromDir}: destination missing: ${result.destination}`);
      }
    }
    fs.rmSync(fromDir, { recursive: true, force: false });
    log(`pruned legacy source directory ${fromDir} after verified migration`);
  }

  return results;
}

export async function verifyStore({ artifactDir, publicKeyPath, log = console.log }) {
  if (!fs.existsSync(artifactDir)) fail(`artifact directory not found: ${artifactDir}`);
  const ledger = readLedger(artifactDir);
  const results = [];
  for (const versionEntry of fs.readdirSync(artifactDir, { withFileTypes: true })) {
    if (!versionEntry.isDirectory() || versionEntry.name.startsWith(".")) continue;
    const versionDir = path.join(artifactDir, versionEntry.name);
    for (const shaEntry of fs.readdirSync(versionDir, { withFileTypes: true })) {
      if (!shaEntry.isDirectory()) continue;
      if (!SHA_SOURCE.test(shaEntry.name)) {
        fail(`unexpected entry in ${versionDir}: ${shaEntry.name}`);
      }
      const candidateDir = path.join(versionDir, shaEntry.name);
      const { manifest, inventory } = await verifyCandidate(candidateDir, { publicKeyPath, log });
      const ledgerEntry = ledger.candidates.find(
        (item) =>
          item.source_sha === shaEntry.name &&
          item.destination === toPosix(path.relative(process.cwd(), candidateDir)),
      );
      if (ledgerEntry) compareInventories(ledgerEntry.files, inventory, `${candidateDir} ledger`);
      log(
        `store candidate ${versionEntry.name}/${shaEntry.name} ${manifest.version} (${inventory.length} file(s), ${manifest.artifacts.length} artifact(s))`,
      );
      results.push({ directory: candidateDir, manifest, inventory });
    }
  }
  if (results.length === 0) fail(`no candidates found under ${artifactDir}`);
  return results;
}

async function main() {
  const { command, options } = parseArgs(process.argv.slice(2));
  const artifactDir = options["artifact-dir"] ?? "release-artifacts";
  const publicKeyPath = options["public-key"] ?? "docs/release-public-key.json";
  switch (command) {
    case "migrate": {
      if (!options.from) usage("migrate needs --from <dir>");
      await migrateLegacy({
        fromDir: options.from,
        artifactDir,
        publicKeyPath,
        pruneSource: Boolean(options["prune-source"]),
      });
      break;
    }
    case "verify":
      await verifyStore({ artifactDir, publicKeyPath });
      break;
    default:
      usage(command ? `unknown command '${command}'` : undefined);
  }
}

const invokedPath = process.argv[1] ? path.resolve(process.argv[1]) : "";
if (invokedPath === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    if (error instanceof UsageError) process.exit(2);
    if (error instanceof ManifestError || error instanceof ArtifactError) {
      console.error(`release-artifacts: ${error.message}`);
      process.exit(1);
    }
    console.error(error);
    process.exit(1);
  });
}

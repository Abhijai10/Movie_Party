#!/usr/bin/env node
import {inspectBuildQualification} from "./build-qualification.mjs";
import {checkReleaseSource} from "./check-release-source.mjs";
// Clean, immutable macOS app archive for release candidates (MP-126).
//
//   node scripts/release/archive-macos.mjs --app "path/Movie Party.app" \
//        --version 0.9.9 --source-sha <40-char-sha> \
//        [--artifact-dir release-artifacts] [--skip-codesign]
//
// Produces release-artifacts/v<version>/<source-sha>/Movie-Party-v<version>-<sha12>-macos-aarch64.app.zip
// using the Info-ZIP `zip` tool with -X (no extra file attributes) and explicit
// file lists that exclude AppleDouble/resource-fork metadata (__MACOSX, ._*,
// .DS_Store) and .gitkeep placeholders. It refuses to overwrite an existing
// archive, verifies required bundle contents and the extraction (executable
// bit, symlinks, codesign when available on macOS), and records streaming
// SHA-256 provenance.

import { spawnSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { hashFile, normalizeVersion } from "./manifest.mjs";
import { artifactDirectory } from "./artifacts.mjs";
import { verifyNativeRuntime } from "./verify-macos-native.mjs";

class ArchiveError extends Error {}
class UsageError extends Error {}

function fail(message) {
  throw new ArchiveError(message);
}

function usage(message) {
  if (message) console.error(`release-archive: ${message}`);
  console.error(
    "usage: archive-macos.mjs --app <path.app> --version <v> --source-sha <sha> [--artifact-dir <dir>] [--skip-codesign]",
  );
  throw new UsageError(message ?? "usage");
}

function parseArgs(argv) {
  const options = {};
  const booleanFlags = new Set(["skip-codesign"]);
  for (let index = 0; index < argv.length; index += 1) {
    const arg = argv[index];
    if (!arg.startsWith("--")) usage(`unexpected argument '${arg}'`);
    const key = arg.slice(2);
    if (booleanFlags.has(key)) {
      options[key] = true;
      continue;
    }
    const value = argv[index + 1];
    if (value === undefined || value.startsWith("--")) usage(`--${key} needs a value`);
    index += 1;
    options[key] = value;
  }
  return options;
}

function run(command, args, options = {}) {
  const result = spawnSync(command, args, { encoding: "utf8", ...options });
  if (result.error) fail(`could not run ${command}: ${result.error.message}`);
  return result;
}

function isJunkName(name) {
  return name === "__MACOSX" || name === ".DS_Store" || name === ".gitkeep" || name.startsWith("._");
}

function isForbiddenPath(relativePath) {
  const segments = relativePath.split("/");
  const lowerSegments = segments.map((segment) => segment.toLowerCase());
  if (lowerSegments.some((segment) => ["node_modules", ".git", "target", ".vite", ".cache"].includes(segment))) {
    return "development cache or repository directory";
  }
  if (lowerSegments.some((segment) => segment.includes("test-fixtures") || segment.includes("test_fixtures"))) {
    return "test fixture directory";
  }
  const name = segments[segments.length - 1];
  const lower = name.toLowerCase();
  if (lower === ".env" || lower.startsWith(".env.")) return "environment/credential file";
  if (/\.(pem|key|p12|pfx|mobileprovision|provisionprofile)$/.test(lower)) return "key or signing file";
  if (lower === "id_rsa" || lower === "id_ed25519") return "SSH private key";
  return null;
}

function readInfoPlist(appDir) {
  const plistPath = path.join(appDir, "Contents", "Info.plist");
  const raw = fs.readFileSync(plistPath);
  const text = raw.toString("utf8");
  if (text.includes("<plist") || text.includes("<?xml")) return text;
  if (process.platform === "darwin") {
    const converted = run("plutil", ["-convert", "xml1", "-o", "-", plistPath]);
    if (converted.status === 0 && converted.stdout.includes("<plist")) return converted.stdout;
  }
  fail(`${plistPath} is not a readable XML property list`);
}

function plistString(plist, key) {
  const pattern = new RegExp(
    `<key>\\s*${key}\\s*</key>\\s*<string>([^<]*)</string>`,
  );
  const match = pattern.exec(plist);
  return match ? match[1] : null;
}

export async function verifyBundle(appDir, { version, sourceSha, skipCodesign = false } = {}) {
  const stat = fs.statSync(appDir);
  if (!stat.isDirectory()) fail(`${appDir} is not a directory`);
  if (!appDir.endsWith(".app")) fail(`${appDir} is not a .app bundle`);

  const required = [
    "Contents/Info.plist",
    "Contents/MacOS/movie-party",
    "Contents/_CodeSignature/CodeResources",
    "Contents/Resources/mpv_runtime/libmpv.dylib",
    "Contents/Resources/third-party/THIRD_PARTY_NOTICES.md",
  ];
  for (const relative of required) {
    const full = path.join(appDir, relative);
    if (!fs.existsSync(full) || !fs.statSync(full).isFile()) {
      fail(`bundle is missing required file: ${relative}`);
    }
    if (fs.statSync(full).size === 0) fail(`bundle file is empty: ${relative}`);
  }

  const executablePath = path.join(appDir, "Contents", "MacOS", "movie-party");
  if (!(skipCodesign && process.platform === "win32") && (fs.statSync(executablePath).mode & 0o111) === 0) {
    fail("Contents/MacOS/movie-party is not executable");
  }

  const mpvDir = path.join(appDir, "Contents", "Resources", "mpv_runtime");
  const mpvFiles = fs.readdirSync(mpvDir);
  const needLibraries = [
    { label: "libass (subtitle rendering)", pattern: /^libass\..*\.dylib$/ },
    { label: "libavcodec (FFmpeg decode)", pattern: /^libavcodec\..*\.dylib$/ },
    { label: "libavformat (FFmpeg demux)", pattern: /^libavformat\..*\.dylib$/ },
    { label: "libswresample (FFmpeg audio)", pattern: /^libswresample\..*\.dylib$/ },
    { label: "libfribidi (subtitle shaping)", pattern: /^libfribidi\..*\.dylib$/ },
    { label: "libharfbuzz (subtitle shaping)", pattern: /^libharfbuzz\..*\.dylib$/ },
    { label: "libfreetype (subtitle fonts)", pattern: /^libfreetype\..*\.dylib$/ },
  ];
  for (const needed of needLibraries) {
    if (!mpvFiles.some((name) => needed.pattern.test(name))) {
      fail(`bundle mpv_runtime is missing ${needed.label}`);
    }
  }

  const noticesPath = path.join(appDir, "Contents", "Resources", "third-party", "THIRD_PARTY_NOTICES.md");
  const notices = fs.readFileSync(noticesPath, "utf8").toLowerCase();
  if (!notices.includes("ffmpeg") || !notices.includes("libass")) {
    fail("THIRD_PARTY_NOTICES.md does not cover FFmpeg and libass");
  }

  const plist = readInfoPlist(appDir);
  const identifier = plistString(plist, "CFBundleIdentifier");
  if (!identifier || identifier.trim().length === 0) {
    fail("Info.plist does not declare CFBundleIdentifier");
  }
  const bundleVersion = plistString(plist, "CFBundleShortVersionString");
  if (version && bundleVersion !== version) {
    fail(`bundle version ${String(bundleVersion)} does not match release version ${version}`);
  }
  if (!plist.includes("<key>CFBundleURLSchemes</key>") || !/<string>\s*movieparty\s*<\/string>/.test(plist)) {
    fail("Info.plist does not declare the movieparty deep link scheme");
  }
  const executableName = plistString(plist, "CFBundleExecutable");
  if (executableName !== "movie-party") {
    fail(`unexpected CFBundleExecutable: ${String(executableName)}`);
  }

  if (!skipCodesign) {
    if (process.platform !== "darwin") fail("Native bundle inspection requires macOS");
    if (identifier !== "app.movieparty.desktop") fail("Unexpected bundle identifier");
    const architecture = run("lipo", ["-archs", executablePath]);
    if (architecture.status !== 0 || architecture.stdout.trim() !== "arm64") fail("Desktop executable is not exact arm64");
    const binary = fs.readFileSync(executablePath);
    const marker = "MP_BUILD_IDENTITY_V1|"+sourceSha+"|"+version+"|1.0|";
    if (!binary.includes(Buffer.from(marker))) fail("Executable lacks exact source/version/protocol identity");
    let qualification;
    try { qualification = inspectBuildQualification(binary, "macos-aarch64", sourceSha, version); }
    catch (error) { fail(error.message); }
    const phone = [];
    for (const name of ["index.html", "app.js", "styles.css"]) {
      const file = fileURLToPath(new URL("../../src-tauri/mobile-web/" + name, import.meta.url));
      if (!binary.includes(fs.readFileSync(file))) fail("Executable lacks compiled phone remote " + name);
      phone.push({name, ...await hashFile(file)});
    }
    const closure = await verifyNativeRuntime(mpvDir);
    const verify = run("codesign", ["--verify", "--deep", "--strict", "--verbose=1", appDir]);
    if (verify.status !== 0) fail("codesign verification failed: "+(verify.stderr || verify.stdout));
    const detail = run("codesign", ["-dv", "--verbose=4", appDir]);
    if (detail.status !== 0) fail("Missing app signature detail");
    const signature = detail.stderr + detail.stdout;
    const signatureStatus = /Signature=adhoc/.test(signature) ? "ad-hoc" :
      /Authority=Developer ID Application:/.test(signature) ? "developer-id" : "other";
    return {verification: "native-inspected", architecture: "arm64", embedded_identity: marker, embedded_qualification: qualification,
      signature_status: signatureStatus, notarization: "not-verified", deep_link: true,
      phone_remote: phone, native_closure: closure, licensing_verified:false};

  }
  return {verification: "fixture-only", signature_status: "not-verified"};
}

/** Collect non-junk files and symlinks, rejecting accidental caches/credentials. */
export function collectEntries(appPath, {fixture = false} = {}) {
  const parent = path.dirname(appPath);
  const bundleName = path.basename(appPath);
  const entries = [];
  const walk = (current, relative) => {
    const children = fs.readdirSync(current, { withFileTypes: true });
    children.sort((a, b) => a.name.localeCompare(b.name));
    for (const child of children) {
      if (isJunkName(child.name)) {
        if (!fixture) fail("Junk must be removed before the app is sealed: "+child.name);
        continue;
      }
      const childRelative = relative ? `${relative}/${child.name}` : child.name;
      const full = path.join(current, child.name);
      const forbidden = isForbiddenPath(childRelative);
      if (forbidden) {
        fail(`refusing to archive ${childRelative}: ${forbidden}`);
      }
      if (child.isDirectory()) {
        walk(full, childRelative);
      } else if (child.isSymbolicLink()) {
        const target = fs.readlinkSync(full);
        const resolved = fs.realpathSync(full);
        if (path.isAbsolute(target) || !resolved.startsWith(fs.realpathSync(appPath)+path.sep))
          fail("Symlink escapes the bundle: "+childRelative);
        entries.push({ archivePath: `${bundleName}/${childRelative}`, relative: childRelative, symlink: true });
      } else if (child.isFile()) {
        entries.push({ archivePath: `${bundleName}/${childRelative}`, relative: childRelative, symlink: false });
      } else {
        fail(`unsupported entry type in bundle: ${childRelative}`);
      }
    }
  };
  walk(appPath, "");
  if (entries.length === 0) fail(`bundle has no archive entries: ${appPath}`);
  return { parent, entries };
}

function listArchive(zipPath) {
  const result = run("unzip", ["-Z1", zipPath]);
  if (result.status !== 0) fail(`unzip listing failed: ${result.stderr || result.stdout}`);
  return result.stdout.split(/\r?\n/).filter((line) => line.length > 0);
}

export async function createArchive(options) {
  if (!options.app) usage("--app is required");
  if (!options.version) usage("--version is required");
  if (!options["source-sha"]) usage("--source-sha is required");
  const version = normalizeVersion(options.version);
  const sourceSha = options["source-sha"];
  if (!/^[0-9a-f]{40}$/.test(sourceSha)) {
    fail("--source-sha must be the full 40-character lowercase commit SHA");
  }
  // zip runs in the bundle parent; the artifact store belongs to our caller.
  const artifactDir = path.resolve(options["artifact-dir"] ?? "release-artifacts");
  const appPath = path.resolve(options.app);
  if (!fs.existsSync(appPath)) fail(`app bundle not found: ${appPath}`);

  if (!options["skip-codesign"]) checkReleaseSource(sourceSha);
  const inspection = await verifyBundle(appPath, { version, sourceSha, skipCodesign: Boolean(options["skip-codesign"]) });

  for (const tool of ["zip", "unzip"]) {
    const probe = spawnSync(tool, ["-v"], { encoding: "utf8" });
    if (probe.error) fail(`required archive tool '${tool}' is not available: ${probe.error.message}`);
  }

  const mask = process.platform === "win32" ? 0o200 : 0o777;
  const { parent, entries } = collectEntries(appPath, {fixture: Boolean(options["skip-codesign"])});
  const bundleName = path.basename(appPath);
  const archiveName = `Movie-Party-v${version}-${sourceSha.slice(0, 12)}-macos-aarch64.app.zip`;
  const destinationDir = artifactDirectory({ artifactDir, version, sourceSha });
  const finalZip = path.join(destinationDir, archiveName);
  const provenancePath = path.join(destinationDir, "release-provenance.json");
  if (fs.existsSync(destinationDir)) {
    fail(`immutable artifact already exists, refusing to overwrite: ${finalZip}`);
  }
  if (fs.existsSync(provenancePath)) {
    fail(`immutable provenance already exists, refusing to overwrite: ${provenancePath}`);
  }

  fs.mkdirSync(path.join(artifactDir, ".staging"), { recursive: true });
  const stageParent = fs.mkdtempSync(path.join(artifactDir, ".staging", "archive-"));
  try {
    const candidate = path.join(stageParent,"candidate");
    fs.mkdirSync(candidate);
    const stagedZip = path.join(candidate, archiveName);
    const zipped = run("zip", ["-X", "-y", "-q", stagedZip, ...entries.map((entry) => entry.archivePath)], {
      cwd: parent,
    });
    if (zipped.status !== 0) fail(`zip failed: ${zipped.stderr || zipped.stdout}`);

    // Verify the archive itself before publishing it.
    const listed = listArchive(stagedZip);
    for (const name of listed) {
      const segments = name.split("/");
      if (
        segments.some((segment) => segment === "__MACOSX") ||
        segments.some((segment) => segment.startsWith("._")) ||
        segments.some((segment) => segment === ".DS_Store" || segment === ".gitkeep")
      ) {
        fail(`archive contains macOS metadata that must not ship: ${name}`);
      }
      const forbidden = isForbiddenPath(name);
      if (forbidden) fail(`archive contains forbidden file ${name}: ${forbidden}`);
    }
    for (const entry of entries) {
      if (!listed.includes(entry.archivePath)) {
        fail(`archive is missing expected entry: ${entry.archivePath}`);
      }
    }
    const archiveDigest = await hashFile(stagedZip);

    // Extract and verify permissions, symlinks, required contents and signature.
    const extractDir = path.join(stageParent, "extract");
    fs.mkdirSync(extractDir, { recursive: true });
    const unzipped = run("unzip", ["-q", stagedZip, "-d", extractDir]);
    if (unzipped.status !== 0) fail(`unzip extraction failed: ${unzipped.stderr || unzipped.stdout}`);
    const extractedApp = path.join(extractDir, bundleName);
    const extractedInspection = await verifyBundle(extractedApp, { version, sourceSha, skipCodesign: Boolean(options["skip-codesign"]) });
    if (JSON.stringify(extractedInspection) !== JSON.stringify(inspection)) fail("Extracted bundle verification changed");
    for (const entry of entries) {
      const extracted = path.join(extractedApp, entry.relative);
      const stat = fs.lstatSync(extracted);
      if (entry.symlink) {
        if (!stat.isSymbolicLink()) fail(`symlink was not preserved in archive: ${entry.relative}`);
        const expectedTarget = fs.readlinkSync(path.join(appPath, entry.relative));
        if (fs.readlinkSync(extracted) !== expectedTarget) {
          fail(`symlink target changed in archive: ${entry.relative}`);
        }
      } else {
        const original = path.join(appPath,entry.relative);
        if (!stat.isFile() || (stat.mode&mask)!==(fs.statSync(original).mode&mask) ||
            JSON.stringify(await hashFile(extracted)) !== JSON.stringify(await hashFile(original)))
          fail("File bytes or permissions changed during archiving: "+entry.relative);
      }
    }
    const sourceBinaryMode = fs.statSync(path.join(appPath, "Contents", "MacOS", "movie-party")).mode & mask;
    const extractedBinaryMode = fs.statSync(path.join(extractedApp, "Contents", "MacOS", "movie-party")).mode & mask;
    if (sourceBinaryMode !== extractedBinaryMode) {
      fail(`executable permissions changed: ${sourceBinaryMode.toString(8)} -> ${extractedBinaryMode.toString(8)}`);
    }

    const provenance = {
      schema: 1,
      product: "Movie Party",
      version,
      source_sha: sourceSha,
      platform: "macos-aarch64",
      protocol: "1.0",
      ...inspection,
      artifact: { name: archiveName, size: archiveDigest.size, sha256: archiveDigest.sha256 },
      created_at: new Date().toISOString(),
    };
    const provenanceBytes = `${JSON.stringify(provenance, null, 2)}\n`;

    const stagedProvenance = path.join(candidate,"release-provenance.json");
    fs.writeFileSync(stagedProvenance, provenanceBytes,{flag:"wx"});
    const provenanceDigest = await hashFile(stagedProvenance);
    fs.writeFileSync(path.join(candidate,"SHA256SUMS"),
      archiveDigest.sha256+"  "+archiveName+"\n"+provenanceDigest.sha256+"  release-provenance.json\n",{flag:"wx"});
    fs.mkdirSync(path.dirname(destinationDir),{recursive:true});
    if (fs.existsSync(destinationDir)) fail("Immutable candidate exists, refusing to overwrite: "+destinationDir);
    // Both files and checksums become visible together, on the same volume.
    if (!options["skip-codesign"]) checkReleaseSource(sourceSha);
    fs.renameSync(candidate,destinationDir);

    console.log(`artifact: ${finalZip}`);
    console.log(`sha256:   ${archiveDigest.sha256}`);
    console.log(`entries:  ${listed.length}`);
    return { path: finalZip, sha256: archiveDigest.sha256, size: archiveDigest.size };
  } finally {
    if (fs.existsSync(stageParent)) fs.rmSync(stageParent, { recursive: true, force: true });
  }
}

async function main() {
  const options = parseArgs(process.argv.slice(2));
  await createArchive(options);
}

const invokedPath = process.argv[1] ? path.resolve(process.argv[1]) : "";
if (invokedPath === fileURLToPath(import.meta.url)) {
  main().catch((error) => {
    if (error instanceof UsageError) process.exit(2);
    if (error instanceof ArchiveError) {
      console.error(`release-archive: ${error.message}`);
      process.exit(1);
    }
    console.error(error);
    process.exit(1);
  });
}

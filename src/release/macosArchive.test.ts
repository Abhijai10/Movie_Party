import { spawnSync } from "node:child_process";
import {
  chmodSync,
  existsSync,
  lstatSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  readlinkSync,
  rmSync,
  statSync,
  symlinkSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

const archiveScript = join(process.cwd(), "scripts", "release", "archive-macos.mjs");
const sourceSha = "0123456789abcdef0123456789abcdef01234567";
const hasArchiveTools = !spawnSync("zip", ["-v"]).error && !spawnSync("unzip", ["-v"]).error;

const dirs: string[] = [];

function tempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), "mp-m29b-archive-"));
  dirs.push(dir);
  return dir;
}

function write(path: string, content: string, mode?: number) {
  mkdirSync(dirname(path), { recursive: true });
  writeFileSync(path, content);
  if (mode !== undefined) chmodSync(path, mode);
}

function makeBundle(parent: string, options: { version?: string } = {}): string {
  const app = join(parent, "Movie Party.app");
  const contents = join(app, "Contents");
  write(
    join(contents, "Info.plist"),
    `<?xml version="1.0" encoding="UTF-8"?>
<!DOCTYPE plist PUBLIC "-//Apple//DTD PLIST 1.0//EN" "http://www.apple.com/DTDs/PropertyList-1.0.dtd">
<plist version="1.0"><dict>
  <key>CFBundleIdentifier</key><string>app.movieparty.desktop</string>
  <key>CFBundleExecutable</key><string>movie-party</string>
  <key>CFBundleShortVersionString</key><string>${options.version ?? "0.9.9"}</string>
  <key>CFBundleURLTypes</key><array><dict>
    <key>CFBundleURLSchemes</key><array><string>movieparty</string></array>
  </dict></array>
</dict></plist>
`,
  );
  write(join(contents, "MacOS", "movie-party"), "#!/bin/sh\nexit 0\n", 0o755);
  write(join(contents, "_CodeSignature", "CodeResources"), "<plist/>\n");
  const resources = join(contents, "Resources");
  write(join(resources, "third-party", "THIRD_PARTY_NOTICES.md"), "FFmpeg and libass notices\n");
  for (const lib of [
    "libmpv.dylib",
    "libass.9.dylib",
    "libavcodec.62.dylib",
    "libavformat.62.dylib",
    "libswresample.6.dylib",
    "libfribidi.0.dylib",
    "libharfbuzz.0.dylib",
    "libfreetype.6.dylib",
  ]) {
    write(join(resources, "mpv_runtime", lib), `binary-${lib}`);
  }
  symlinkSync(
    "mpv_runtime/libmpv.dylib",
    join(resources, "libmpv-link.dylib"),
  );
  // Files that must never ship in the clean archive.
  write(join(resources, "._Info.plist"), "appledouble junk");
  write(join(resources, ".DS_Store"), "ds store junk");
  write(join(resources, ".gitkeep"), "");
  return app;
}

function runArchive(app: string, artifactDir: string, extra: string[] = [], cwd?: string) {
  return spawnSync(
    process.execPath,
    [
      archiveScript,
      "--app",
      app,
      "--version",
      "0.9.9",
      "--source-sha",
      sourceSha,
      "--artifact-dir",
      artifactDir,
      "--skip-codesign",
      ...extra,
    ],
    { encoding: "utf8", cwd },
  );
}

function zipEntries(zipPath: string): string[] {
  const result = spawnSync("unzip", ["-Z1", zipPath], { encoding: "utf8" });
  expect(result.status, result.stderr).toBe(0);
  return result.stdout.split(/\r?\n/).filter(Boolean);
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe.skipIf(!hasArchiveTools)("clean macOS release archive", () => {
  it("creates a clean immutable archive with preserved permissions, symlinks and provenance", () => {
    const root = tempDir();
    const app = makeBundle(root);
    const store = join(root, "release-artifacts");
    const result = runArchive(app, store);
    expect(result.status, result.stderr).toBe(0);
    const destDir = join(store, "v0.9.9", sourceSha);
    const zipPath = join(destDir, "Movie-Party-v0.9.9-0123456789ab-macos-aarch64.app.zip");
    expect(existsSync(zipPath)).toBe(true);
    const entries = zipEntries(zipPath);
    expect(entries).toContain("Movie Party.app/Contents/Info.plist");
    expect(entries).not.toContain("__MACOSX");
    for (const entry of entries) {
      expect(entry).not.toContain("__MACOSX");
      expect(entry.split("/").some((part) => part.startsWith("._"))).toBe(false);
      expect(entry.split("/").some((part) => part === ".DS_Store" || part === ".gitkeep")).toBe(false);
    }

    const extract = join(tempDir(), "extract");
    mkdirSync(extract, { recursive: true });
    const unzipped = spawnSync("unzip", ["-q", zipPath, "-d", extract], { encoding: "utf8" });
    expect(unzipped.status, unzipped.stderr).toBe(0);
    const extractedApp = join(extract, "Movie Party.app");
    const permissionMask=process.platform==="win32"?0o200:0o777;
    expect(statSync(join(extractedApp, "Contents", "MacOS", "movie-party")).mode & permissionMask)
      .toBe(statSync(join(app,"Contents","MacOS","movie-party")).mode & permissionMask);
    expect(readlinkSync(join(extractedApp, "Contents", "Resources", "libmpv-link.dylib"))).toBe(
      "mpv_runtime/libmpv.dylib",
    );
    expect(lstatSync(join(extractedApp, "Contents", "Resources", "libmpv-link.dylib")).isSymbolicLink()).toBe(true);

    const provenance = JSON.parse(
      readFileSync(join(destDir, "release-provenance.json"), "utf8"),
    ) as {
      version: string;
      source_sha: string;
      artifact: { name: string; sha256: string };
    };
    expect(provenance.version).toBe("0.9.9");
    expect(provenance.source_sha).toBe(sourceSha);
    expect(provenance).toMatchObject({ verification: "fixture-only", signature_status: "not-verified" });
    expect(provenance.artifact.name).toBe("Movie-Party-v0.9.9-0123456789ab-macos-aarch64.app.zip");
    expect(provenance.artifact.sha256).toMatch(/^[0-9a-f]{64}$/);
    const sums = readFileSync(join(destDir, "SHA256SUMS"), "utf8");
    expect(sums).toContain(`${provenance.artifact.sha256}  ${provenance.artifact.name}`);
    expect(sums).toContain("release-provenance.json");
  });

  it("anchors the workflow's relative artifact directory to the invocation directory, not the app bundle", () => {
    const root = tempDir();
    const app = makeBundle(join(root, "target", "release", "bundle", "macos"));
    const result = runArchive(app, "release-artifacts", [], root);
    expect(result.status, result.stderr || result.stdout).toBe(0);
    expect(existsSync(join(root, "release-artifacts", "v0.9.9", sourceSha, "release-provenance.json"))).toBe(true);
    expect(existsSync(join(dirname(app), "release-artifacts"))).toBe(false);
  });

  it("refuses to overwrite an immutable artifact on a repeated run", () => {
    const root = tempDir();
    const app = makeBundle(root);
    const store = join(root, "release-artifacts");
    const first = runArchive(app, store);
    expect(first.status, first.stderr).toBe(0);
    const zipPath = join(
      store,
      "v0.9.9",
      sourceSha,
      "Movie-Party-v0.9.9-0123456789ab-macos-aarch64.app.zip",
    );
    const before = readFileSync(zipPath);
    const second = runArchive(app, store);
    expect(second.status).toBe(1);
    expect(second.stderr).toContain("refusing to overwrite");
    expect(readFileSync(zipPath).equals(before)).toBe(true);
  });

  it("refuses a bundle containing accidental credentials or development caches", () => {
    const root = tempDir();
    const app = makeBundle(root);
    write(join(app, "Contents", "Resources", ".env"), "SECRET=not-real");
    const result = runArchive(app, join(root, "release-artifacts"));
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("environment/credential file");

    const root2 = tempDir();
    const app2 = makeBundle(root2);
    write(join(app2, "Contents", "node_modules", "left-pad", "index.js"), "module.exports = 1;");
    const result2 = runArchive(app2, join(root2, "release-artifacts"));
    expect(result2.status).toBe(1);
    expect(result2.stderr).toContain("development cache");
  });

  it("rejects a symlink that escapes the staged bundle and never exposes a partial candidate", () => {
    const root=tempDir(), app=makeBundle(root), store=join(root,"release-artifacts");
    write(join(root,"outside.txt"),"owned synthetic fixture");
    symlinkSync(join(root,"outside.txt"),join(app,"Contents","Resources","escaping"));
    const result=runArchive(app,store);
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("Symlink escapes the bundle");
    expect(existsSync(join(store,"v0.9.9",sourceSha))).toBe(false);
  });

  it("rejects a bundle missing required runtime or with mismatched version", () => {
    const root = tempDir();
    const app = makeBundle(root, { version: "0.9.8" });
    const mismatch = runArchive(app, join(root, "release-artifacts"));
    expect(mismatch.status).toBe(1);
    expect(mismatch.stderr).toContain("does not match release version");

    const root2 = tempDir();
    const app2 = makeBundle(root2);
    rmSync(join(app2, "Contents", "Resources", "mpv_runtime", "libass.9.dylib"));
    const missing = runArchive(app2, join(root2, "release-artifacts"));
    expect(missing.status).toBe(1);
    expect(missing.stderr).toContain("libass");
  });
});

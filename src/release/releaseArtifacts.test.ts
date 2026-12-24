import { spawn, spawnSync } from "node:child_process";
import crypto from "node:crypto";
import {
  existsSync,
  mkdtempSync,
  mkdirSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";

const manifestScript = join(process.cwd(), "scripts", "release", "manifest.mjs");
const artifactsScript = join(process.cwd(), "scripts", "release", "artifacts.mjs");
const legacyShas = {
  m22a: "0b903f9c3055268d60dc2c45a476be0c18e3e3e9",
  m24a: "2f1ffbfe98b393a292ddacc62a0916cf5499c3d9",
  m26b: "6532516f028f2f4caa93854fa0d2000a07bdc1bf",
};

const dirs: string[] = [];

function tempDir(): string {
  const dir = mkdtempSync(join(tmpdir(), "mp-m29b-artifacts-"));
  dirs.push(dir);
  return dir;
}

function run(args: string[]) {
  return spawnSync(process.execPath, args, { encoding: "utf8" });
}

function sha256(file: string): string {
  return crypto.createHash("sha256").update(readFileSync(file)).digest("hex");
}

function signCandidate(
  dir: string,
  artifactName: string,
  keys: { privateKey: string; publicKeyJson: string },
  options: { absoluteSums?: boolean; body?: Buffer } = {},
): string {
  mkdirSync(dir, { recursive: true });
  const artifact = join(dir, artifactName);
  writeFileSync(artifact, options.body ?? crypto.randomBytes(16 * 1024));
  const created = run([
    manifestScript,
    "create",
    "--version",
    "0.9.9",
    "--artifact",
    `macos-aarch64:${artifact}`,
    "--out",
    dir,
    "--key",
    keys.privateKey,
    "--released-at",
    "2026-12-17T00:00:00.000Z",
  ]);
  expect(created.status, created.stderr).toBe(0);
  const digest = sha256(artifact);
  writeFileSync(
    join(dir, "SHA256SUMS"),
    `${digest}  ${options.absoluteSums ? artifact : artifactName}\n`,
  );
  return artifact;
}

function setupLegacySource(publicKeyJson: string) {
  const root = tempDir();
  const keysDir = join(root, "keys");
  const keygen = run([manifestScript, "keygen", "--out", keysDir, "--public-json", publicKeyJson]);
  expect(keygen.status, keygen.stderr).toBe(0);
  const keys = {
    privateKey: join(keysDir, "release-signing-key.pem"),
    publicKeyJson,
  };
  const from = join(root, "rc");
  mkdirSync(from, { recursive: true });
  signCandidate(from, "Movie-Party-0.9.9-macos-aarch64.app.zip", keys);
  signCandidate(join(from, "m24a"), "Movie-Party-0.9.9-macos-aarch64-m24a.app.zip", keys);
  signCandidate(join(from, "m26b"), "Movie-Party-0.9.9-macos-aarch64-m26b.app.zip", keys, {
    absoluteSums: true,
  });
  return { root, from, keys, store: join(root, "release-artifacts") };
}

function migrateArgs(fixture: ReturnType<typeof setupLegacySource>, extra: string[] = []) {
  return [
    artifactsScript,
    "migrate",
    "--from",
    fixture.from,
    "--artifact-dir",
    fixture.store,
    "--public-key",
    fixture.keys.publicKeyJson,
    ...extra,
  ];
}

afterEach(() => {
  for (const dir of dirs.splice(0)) rmSync(dir, { recursive: true, force: true });
});

describe("immutable release artifact store", () => {
  it("migrates legacy candidates byte-for-byte with verified before/after hashes", () => {
    const fixture = setupLegacySource(join(tempDir(), "public.json"));
    const sourceModes = {
      m22a: statSync(join(fixture.from, "Movie-Party-0.9.9-macos-aarch64.app.zip")).mode,
      m24a: statSync(join(fixture.from, "m24a", "Movie-Party-0.9.9-macos-aarch64-m24a.app.zip")).mode,
      m26b: statSync(join(fixture.from, "m26b", "Movie-Party-0.9.9-macos-aarch64-m26b.app.zip")).mode,
    };
    const before = {
      m22a: sha256(join(fixture.from, "Movie-Party-0.9.9-macos-aarch64.app.zip")),
      m24a: sha256(join(fixture.from, "m24a", "Movie-Party-0.9.9-macos-aarch64-m24a.app.zip")),
      m26b: sha256(join(fixture.from, "m26b", "Movie-Party-0.9.9-macos-aarch64-m26b.app.zip")),
    };
    const result = run(migrateArgs(fixture, ["--prune-source"]));
    expect(result.status, result.stderr).toBe(0);
    expect(existsSync(fixture.from)).toBe(false);
    expect(result.stdout).toContain("migrated: m22a");
    expect(result.stdout).toContain("migrated: m24a");
    expect(result.stdout).toContain("migrated: m26b");

    const files: Record<string, string> = {
      m22a: "Movie-Party-0.9.9-macos-aarch64.app.zip",
      m24a: "Movie-Party-0.9.9-macos-aarch64-m24a.app.zip",
      m26b: "Movie-Party-0.9.9-macos-aarch64-m26b.app.zip",
    };
    for (const [label, name] of Object.entries(files)) {
      const dir = join(fixture.store, "v0.9.9", legacyShas[label as keyof typeof legacyShas]);
      expect(existsSync(join(dir, "release-manifest.json"))).toBe(true);
      expect(existsSync(join(dir, "release-manifest.sig"))).toBe(true);
      expect(existsSync(join(dir, "SHA256SUMS"))).toBe(true);
      expect(sha256(join(dir, name))).toBe(before[label as keyof typeof before]);
      const copiedMode = statSync(join(dir, name)).mode;
      const originalMode = sourceModes[label as keyof typeof sourceModes];
      if (process.platform === "win32") {
        // Node chmod maps to the Windows read-only attribute; NTFS ACLs and
        // POSIX group/other bits are not expressible through this API.
        expect(Boolean(copiedMode & 0o222)).toBe(Boolean(originalMode & 0o222));
        expect(statSync(join(dir, name)).isFile()).toBe(true);
      } else {
        expect(copiedMode & 0o777).toBe(originalMode & 0o777);
      }
    }
    const ledger = JSON.parse(
      readFileSync(join(fixture.store, "migration-ledger.json"), "utf8"),
    ) as {
      candidates: Array<{
        verified_before: boolean;
        verified_after: boolean;
        files: Array<{ path: string }>;
      }>;
    };
    expect(ledger.candidates).toHaveLength(3);
    for (const entry of ledger.candidates) {
      expect(entry.verified_before).toBe(true);
      expect(entry.verified_after).toBe(true);
      expect(entry.files.some((file) => file.path.endsWith(".app.zip"))).toBe(true);
    }
    const verify = run([
      artifactsScript,
      "verify",
      "--artifact-dir",
      fixture.store,
      "--public-key",
      fixture.keys.publicKeyJson,
    ]);
    expect(verify.status, verify.stderr).toBe(0);
    expect(verify.stdout.match(/^verified /gm)).toHaveLength(3);
  });

  it("is idempotent for identical candidates and refuses to overwrite different ones", () => {
    const fixture = setupLegacySource(join(tempDir(), "public.json"));
    const first = run(migrateArgs(fixture));
    expect(first.status, first.stderr).toBe(0);
    const second = run(migrateArgs(fixture));
    expect(second.status, second.stderr).toBe(0);
    expect(second.stdout).toContain("already-present: m22a");

    const destFile = join(
      fixture.store,
      "v0.9.9",
      legacyShas.m24a,
      "Movie-Party-0.9.9-macos-aarch64-m24a.app.zip",
    );
    const originalHash = sha256(destFile);
    writeFileSync(destFile, Buffer.from("tampered destination bytes"));
    const tamperedHash = sha256(destFile);
    const conflict = run(migrateArgs(fixture));
    expect(conflict.status).toBe(1);
    expect(conflict.stderr).toMatch(/mismatch|digest/);
    expect(sha256(destFile)).toBe(tamperedHash);
    expect(tamperedHash).not.toBe(originalHash);
  });

  it("leaves source intact and publishes nothing when verification fails", () => {
    const fixture = setupLegacySource(join(tempDir(), "public.json"));
    const artifact = join(fixture.from, "Movie-Party-0.9.9-macos-aarch64.app.zip");
    const bytes = readFileSync(artifact);
    bytes[0] = (bytes[0] ?? 0) ^ 0xff;
    writeFileSync(artifact, bytes);
    const result = run(migrateArgs(fixture, ["--prune-source"]));
    expect(result.status).toBe(1);
    expect(result.stderr).toContain("sha256");
    expect(existsSync(fixture.from)).toBe(true);
    expect(existsSync(join(fixture.store, "v0.9.9", legacyShas.m22a))).toBe(false);
    expect(existsSync(join(fixture.store, "v0.9.9", legacyShas.m24a))).toBe(false);
  });

  it("does not confuse stale or concurrent staging directories", async () => {
    const fixture = setupLegacySource(join(tempDir(), "public.json"));
    const stale = join(fixture.store, ".staging", "stale-interrupted-build");
    mkdirSync(stale, { recursive: true });
    writeFileSync(join(stale, "partial.bin"), "partial");

    const runAsync = (args: string[]) =>
      new Promise<{ status: number | null; stderr: string; stdout: string }>((resolve) => {
        const child = spawn(process.execPath, args, { stdio: ["ignore", "pipe", "pipe"] });
        let stdout = "";
        let stderr = "";
        child.stdout.on("data", (chunk: Buffer | string) => {
          stdout += chunk.toString();
        });
        child.stderr.on("data", (chunk: Buffer | string) => {
          stderr += chunk.toString();
        });
        child.on("close", (status) => {
          resolve({ status, stdout, stderr });
        });
      });

    const [left, right] = await Promise.all([runAsync(migrateArgs(fixture)), runAsync(migrateArgs(fixture))]);
    expect(left.status, left.stderr).toBe(0);
    expect(right.status, right.stderr).toBe(0);
    const verify = run([
      artifactsScript,
      "verify",
      "--artifact-dir",
      fixture.store,
      "--public-key",
      fixture.keys.publicKeyJson,
    ]);
    expect(verify.status, verify.stderr).toBe(0);
    expect(verify.stdout.match(/^verified /gm)).toHaveLength(3);
    expect(existsSync(join(stale, "partial.bin"))).toBe(true);
    expect(existsSync(join(fixture.store, "v0.9.9", legacyShas.m26b, "movie-party"))).toBe(false);
  });

  it("detects tampering in the immutable store", () => {
    const fixture = setupLegacySource(join(tempDir(), "public.json"));
    expect(run(migrateArgs(fixture)).status).toBe(0);
    const dest = join(
      fixture.store,
      "v0.9.9",
      legacyShas.m26b,
      "Movie-Party-0.9.9-macos-aarch64-m26b.app.zip",
    );
    const bytes = readFileSync(dest);
    bytes[10] = (bytes[10] ?? 0) ^ 0xff;
    writeFileSync(dest, bytes);
    const verify = run([
      artifactsScript,
      "verify",
      "--artifact-dir",
      fixture.store,
      "--public-key",
      fixture.keys.publicKeyJson,
    ]);
    expect(verify.status).toBe(1);
    expect(verify.stderr).toContain("sha256");
  });
});

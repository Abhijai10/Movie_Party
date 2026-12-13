import {
  cpSync,
  existsSync,
  mkdirSync,
  mkdtempSync,
  readFileSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { afterEach, describe, expect, it } from "vitest";
import type { Plugin } from "vite";
import {
  hashFile,
  preserveReleaseArtifacts,
  readStaged,
  restoreRelease,
  stageRelease,
} from "./preserveReleaseArtifacts";

const CANDIDATE = {
  "Movie-Party-0.9.9-macos-aarch64.app.zip": Buffer.alloc(4096, 7),
  SHA256SUMS: Buffer.from("c1e43a829623e694cddf45ededabdb2f8dc13adf1a1c249b83af6d28dc85d707  app.zip\n"),
  "release-manifest.json": Buffer.from('{"schema":1,"channel":"beta"}\n'),
  "release-manifest.sig": Buffer.alloc(64, 3),
  "notes/README.txt": Buffer.from("keep the candidate out of the emptied directory\n"),
};

const roots: string[] = [];

function fixtureRoot(): string {
  const root = mkdtempSync(join(tmpdir(), "mp-release-guard-"));
  roots.push(root);
  return root;
}

function writeCandidate(root: string): string {
  const dir = join(root, "dist", "rc");
  mkdirSync(dir, { recursive: true });
  for (const [path, bytes] of Object.entries(CANDIDATE)) {
    const target = join(dir, path);
    mkdirSync(dirname(target), { recursive: true });
    writeFileSync(target, bytes);
  }
  return dir;
}

function hashes(dir: string, paths: string[]): Record<string, string> {
  return Object.fromEntries(paths.map((path) => [path, hashFile(join(dir, path))]));
}

const PATHS = Object.keys(CANDIDATE);

function hook(
  plugin: Plugin,
  name: "buildStart" | "buildEnd" | "writeBundle" | "closeBundle",
) {
  return (context: { warn: (message: string) => void }): void => {
    const value = plugin[name];
    if (typeof value === "function") {
      (value as unknown as (this: unknown) => void).call(context);
      return;
    }
    if (value !== undefined) {
      (value.handler as unknown as (this: unknown) => void).call(context);
    }
  };
}

function warnings(): { warn: (message: string) => void; messages: string[] } {
  const messages: string[] = [];
  return { messages, warn: (message: string) => messages.push(message) };
}

afterEach(() => {
  while (roots.length > 0) {
    const root = roots.pop();
    if (root !== undefined) rmSync(root, { recursive: true, force: true });
  }
});

describe("release artifact guard", () => {
  it("puts every release file back when vite empties dist/", () => {
    const root = fixtureRoot();
    const releaseDir = writeCandidate(root);
    const before = hashes(releaseDir, PATHS);
    const plugin = preserveReleaseArtifacts({ root });
    const log = warnings();

    hook(plugin, "buildStart")(log);
    // Rollup runs buildEnd before the output phase, where vite's renderStart
    // empties outDir and writes the bundle. Restoring at buildEnd is too early.
    hook(plugin, "buildEnd")(log);
    rmSync(join(root, "dist"), { recursive: true, force: true });
    hook(plugin, "writeBundle")(log);

    expect(hashes(releaseDir, PATHS)).toEqual(before);
    expect(statSync(join(releaseDir, "Movie-Party-0.9.9-macos-aarch64.app.zip")).size).toBe(4096);
    expect(readFileSync(join(releaseDir, "SHA256SUMS"), "utf8")).toBe(CANDIDATE.SHA256SUMS.toString());
    expect(existsSync(join(root, "node_modules", ".cache", "mp-release-rc"))).toBe(false);
    expect(log.messages.join("\n")).toContain("holding 5 release file(s)");
    expect(log.messages.join("\n")).toContain("restored 5 release file(s)");

    // closeBundle runs after writeBundle and must be a no-op, not a second copy.
    hook(plugin, "closeBundle")(log);
    expect(hashes(releaseDir, PATHS)).toEqual(before);
  });

  it("keeps the staged copy through buildEnd, before the outDir is emptied", () => {
    const root = fixtureRoot();
    const releaseDir = writeCandidate(root);
    const stage = join(root, "node_modules", ".cache", "mp-release-rc");
    const plugin = preserveReleaseArtifacts({ root });
    const log = warnings();

    hook(plugin, "buildStart")(log);
    hook(plugin, "buildEnd")(log);

    expect(existsSync(stage)).toBe(true);
    expect(readStaged(stage)?.files).toHaveLength(5);
    expect(existsSync(releaseDir)).toBe(true);
  });

  it("restores through closeBundle when no bundle is written", () => {
    const root = fixtureRoot();
    const releaseDir = writeCandidate(root);
    const before = hashes(releaseDir, PATHS);
    const plugin = preserveReleaseArtifacts({ root });

    hook(plugin, "buildStart")(warnings());
    rmSync(join(root, "dist"), { recursive: true, force: true });
    hook(plugin, "closeBundle")(warnings());

    expect(hashes(releaseDir, PATHS)).toEqual(before);
  });

  it("recovers from a build killed after the directory was emptied", () => {
    const root = fixtureRoot();
    const releaseDir = writeCandidate(root);
    const before = hashes(releaseDir, PATHS);
    const stage = join(root, "node_modules", ".cache", "mp-release-rc");
    stageRelease(releaseDir, stage);
    rmSync(join(root, "dist"), { recursive: true, force: true });

    const plugin = preserveReleaseArtifacts({ root });
    const log = warnings();
    hook(plugin, "buildStart")(log);

    expect(hashes(releaseDir, PATHS)).toEqual(before);
    expect(readStaged(stage)?.files).toHaveLength(5);
    expect(log.messages.join("\n")).toContain("restored 5 release file(s)");

    hook(plugin, "closeBundle")(log);
    expect(hashes(releaseDir, PATHS)).toEqual(before);
  });

  it("leaves a file that already matches alone and replaces a changed one", () => {
    const root = fixtureRoot();
    const releaseDir = writeCandidate(root);
    const before = hashes(releaseDir, PATHS);
    const stage = join(root, "stage");
    stageRelease(releaseDir, stage);

    writeFileSync(join(releaseDir, "SHA256SUMS"), "tampered\n");

    const restored = restoreRelease(stage);

    expect(restored?.restored).toEqual(["SHA256SUMS"]);
    expect(hashes(releaseDir, PATHS)).toEqual(before);
  });

  it("fails loudly and keeps the staged copy when a file cannot be restored", () => {
    const root = fixtureRoot();
    const releaseDir = writeCandidate(root);
    const stage = join(root, "stage");
    stageRelease(releaseDir, stage);
    rmSync(join(root, "dist"), { recursive: true, force: true });
    rmSync(join(stage, "release-manifest.sig"));

    expect(() => restoreRelease(stage)).toThrow(/release-manifest\.sig is missing/);
    expect(existsSync(join(stage, "release-manifest.json"))).toBe(true);
  });

  it("does nothing when no release directory exists", () => {
    const root = fixtureRoot();
    mkdirSync(join(root, "dist"), { recursive: true });
    writeFileSync(join(root, "dist", "index.html"), "<!doctype html>");
    const plugin = preserveReleaseArtifacts({ root });
    const log = warnings();

    hook(plugin, "buildStart")(log);
    hook(plugin, "buildEnd")(log);
    hook(plugin, "closeBundle")(log);

    expect(log.messages).toEqual([]);
    expect(existsSync(join(root, "node_modules"))).toBe(false);
    expect(existsSync(join(root, "dist", "rc"))).toBe(false);
  });

  it("stages a copy rather than moving, so dist/rc survives until vite empties it", () => {
    const root = fixtureRoot();
    const releaseDir = writeCandidate(root);
    const plugin = preserveReleaseArtifacts({ root });

    hook(plugin, "buildStart")(warnings());

    expect(existsSync(join(releaseDir, "release-manifest.sig"))).toBe(true);
    expect(existsSync(join(root, "node_modules", ".cache", "mp-release-rc", "release-manifest.sig"))).toBe(true);
  });

  it("remembers where the files came from, not where it was told to look twice", () => {
    const root = fixtureRoot();
    const releaseDir = writeCandidate(root);
    const stage = join(root, "stage");
    cpSync(releaseDir, stage, { recursive: true });
    const prints = stageRelease(releaseDir, stage);

    expect(prints?.source).toBe(stage);
    expect(readStaged(stage)?.source).toBe(releaseDir);
  });
});

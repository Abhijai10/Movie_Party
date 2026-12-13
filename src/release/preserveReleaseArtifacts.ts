import { createHash } from "node:crypto";
import {
  cpSync,
  existsSync,
  mkdirSync,
  readFileSync,
  readdirSync,
  rmSync,
  statSync,
  writeFileSync,
} from "node:fs";
import { dirname, join, resolve } from "node:path";
import type { Plugin } from "vite";

// The release candidate is packaged into dist/rc/ (docs/M22A_REPORT.md §3.1),
// and `vite build` empties dist/ in `renderStart` before writing anything. The
// ZIP, manifest, signature and sums cannot be rebuilt on this machine, so the
// guard copies them aside before the build and puts them back afterwards.

const MANIFEST_FILE = "stage-manifest.json";

export interface ReleaseFileFingerprint {
  path: string;
  sha256: string;
  size: number;
}

export interface ReleaseFingerprints {
  source: string;
  files: ReleaseFileFingerprint[];
}

export interface PreserveOptions {
  root: string;
  outDir?: string;
  stageDir?: string;
}

export function hashFile(path: string): string {
  return createHash("sha256").update(readFileSync(path)).digest("hex");
}

function listFiles(dir: string, base = ""): string[] {
  const files: string[] = [];
  for (const entry of readdirSync(join(dir, base), { withFileTypes: true })) {
    const path = base ? `${base}/${entry.name}` : entry.name;
    if (entry.isDirectory()) files.push(...listFiles(dir, path));
    else if (entry.isFile()) files.push(path);
  }
  return files.sort();
}

export function fingerprint(dir: string): ReleaseFingerprints {
  return {
    source: dir,
    files: listFiles(dir).map((path) => ({
      path,
      sha256: hashFile(join(dir, path)),
      size: statSync(join(dir, path)).size,
    })),
  };
}

/** Copy `dir` aside to `stage`. Returns null when there is nothing to protect. */
export function stageRelease(dir: string, stage: string): ReleaseFingerprints | null {
  if (!existsSync(dir)) return null;
  rmSync(stage, { recursive: true, force: true });
  mkdirSync(stage, { recursive: true });
  cpSync(dir, stage, { recursive: true });
  const prints = fingerprint(stage);
  writeFileSync(
    join(stage, MANIFEST_FILE),
    `${JSON.stringify({ source: dir, files: prints.files }, null, 2)}\n`,
  );
  return prints;
}

export function readStaged(stage: string): ReleaseFingerprints | null {
  const manifest = join(stage, MANIFEST_FILE);
  if (!existsSync(manifest)) return null;
  return JSON.parse(readFileSync(manifest, "utf8")) as ReleaseFingerprints;
}

/**
 * Put every staged file back, byte for byte. A file that already matches its
 * fingerprint is left alone, so this is safe to call twice. On any mismatch the
 * staging copy is kept and an error is thrown: losing the candidate silently is
 * the outcome this guard exists to prevent.
 */
export function restoreRelease(stage: string): { source: string; restored: string[] } | null {
  const prints = readStaged(stage);
  if (prints === null) return null;

  const restored: string[] = [];
  mkdirSync(prints.source, { recursive: true });
  for (const file of prints.files) {
    const target = join(prints.source, file.path);
    const staged = join(stage, file.path);
    if (existsSync(target) && hashFile(target) === file.sha256) continue;
    if (!existsSync(staged)) {
      throw new Error(
        `release file ${file.path} is missing from both ${prints.source} and the staging copy ${stage}`,
      );
    }
    mkdirSync(dirname(target), { recursive: true });
    cpSync(staged, target);
    if (hashFile(target) !== file.sha256) {
      throw new Error(
        `release file ${file.path} did not restore byte for byte (staged copy kept in ${stage})`,
      );
    }
    restored.push(file.path);
  }
  rmSync(stage, { recursive: true, force: true });
  return { source: prints.source, restored };
}

export function preserveReleaseArtifacts(options: PreserveOptions): Plugin {
  const releaseDir = resolve(options.root, options.outDir ?? "dist", "rc");
  const stageDir = resolve(
    options.root,
    options.stageDir ?? join("node_modules", ".cache", "mp-release-rc"),
  );

  const putBack = (warn: (message: string) => void): void => {
    const result = restoreRelease(stageDir);
    if (result !== null && result.restored.length > 0) {
      warn(
        `[mp-release-guard] restored ${String(result.restored.length)} release file(s) into ${result.source}`,
      );
    }
  };

  return {
    name: "mp-preserve-release-artifacts",
    apply: "build",
    buildStart() {
      const warn = this.warn.bind(this);
      // A build killed between emptying dist/ and restoring it leaves only the
      // staging copy; put it back before staging again.
      putBack(warn);
      const staged = stageRelease(releaseDir, stageDir);
      if (staged !== null) {
        warn(
          `[mp-release-guard] holding ${String(staged.files.length)} release file(s) from ${releaseDir}; they are restored when the build ends`,
        );
      }
    },
    // Vite empties outDir in `renderStart`, which Rollup runs after `buildEnd`
    // and before the bundle is written, so the files must stay staged until the
    // output phase. Restoring in `buildEnd` would drop them one step too early.
    writeBundle() {
      putBack(this.warn.bind(this));
    },
    closeBundle() {
      putBack(this.warn.bind(this));
    },
  };
}

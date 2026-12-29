// A fresh qualification check before staging any actual native archive. Cargo
// can cache build-script output; this also catches source changes after build.
import { spawnSync } from "node:child_process";
import path from "node:path";
import { fileURLToPath } from "node:url";

const sourceRoot = fileURLToPath(new URL("../../", import.meta.url));
export function checkReleaseSource(expected, root = sourceRoot) {
  if (!/^[0-9a-f]{40}$/.test(expected)) throw Error("Invalid exact release source");
  const git = (args) => {
    const result = spawnSync("git", ["-C", root, ...args], {
      encoding:"utf8", timeout:10000, maxBuffer:1024*1024,
      env:{...process.env, GIT_OPTIONAL_LOCKS:"0"},
      stdio:["ignore", "pipe", "pipe"],
    });
    if (result.error || result.status !== 0) throw Error("Could not verify exact release source");
    return result.stdout;
  };
  if (git(["rev-parse", "--verify", "HEAD"]).trim() !== expected)
    throw Error("Exact release source mismatch");
  if (git(["status", "--porcelain=v1", "-z", "--untracked-files=normal"]) !== "")
    throw Error("Release source is dirty (tracked or nonignored untracked)");
  return true;
}

if (process.argv[1] && path.resolve(process.argv[1]) === fileURLToPath(import.meta.url)) {
  try { checkReleaseSource(process.argv.length === 3 ? process.argv[2] : ""); }
  catch (error) { console.error(error.message); process.exitCode = 1; }
}

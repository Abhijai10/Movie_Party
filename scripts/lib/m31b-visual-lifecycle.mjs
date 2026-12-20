import assert from "node:assert/strict";
import { lstat, mkdtemp, readdir, readFile, realpath, rm } from "node:fs/promises";
import path from "node:path";
import os from "node:os";

const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function allocateVisualProfile(root = os.tmpdir(), {
  remove = rm, stat = lstat, pause = sleep,
} = {}) {
  const parent = await realpath(root);
  const profile = await mkdtemp(path.join(parent, "mp-m31b-"));
  const initial = await stat(profile, { bigint: true });
  assert(initial.isDirectory());
  return Object.freeze({
    path: profile,
    async remove() {
      // This closure owns only the exact freshly allocated directory. No caller
      // can substitute a profile path, and a replacement is never deleted.
      for (let attempt = 0; ; attempt++) {
        let current;
        try { current = await stat(profile, { bigint: true }); }
        catch (error) {
          if (error.code === "ENOENT") return;
          throw error;
        }
        if (!current.isDirectory() || current.dev !== initial.dev || current.ino !== initial.ino) {
          throw new Error("Owned Chromium profile was replaced; refusing to remove it: " + profile);
        }
        try {
          await remove(profile, { recursive: true, force: true, maxRetries: 0 });
          return;
        } catch (error) {
          if (!["ENOTEMPTY", "EBUSY"].includes(error.code) || attempt === 2) throw error;
          // Only short filesystem races are eligible, never re-run a visual assertion.
          await pause(50 * (attempt + 1));
        }
      }
    },
  });
}

export async function settleWithin(result, ms) {
  let timer;
  try {
    return await Promise.race([
      result.then((value) => ({ finished: true, value })),
      new Promise((resolve) => { timer = setTimeout(() => resolve({ finished: false }), ms); }),
    ]);
  } finally { clearTimeout(timer); }
}

export function watchBrowser(child) {
  let launchError;
  let closed = false;
  const done = new Promise((resolve) => child.once("close", (code, signal) => {
    closed = true;
    resolve({ code, signal });
  }));
  child.on("error", (error) => { launchError ??= error; });
  return {
    child, done,
    get closed() { return closed; },
    get launchError() { return launchError; },
  };
}

// Linux child processes can be in a different pgrp within the same isolated
// session. A zombie cannot write the profile. Never signal PIDs found here.
export async function hasLiveBrowserSession(pid, {
  platform = process.platform, list = readdir, read = readFile,
} = {}) {
  assert(Number.isSafeInteger(pid) && pid > 0);
  if (platform !== "linux") {
    // On the managed macOS runner, use a non-signaling existence check. The
    // browser is the leader of an explicitly detached process group.
    try { process.kill(-pid, 0); return true; }
    catch (error) {
      if (error.code === "ESRCH") return false;
      throw error;
    }
  }
  for (const entry of await list("/proc")) {
    if (!/^\d+$/.test(entry)) continue;
    try {
      const record = await read("/proc/" + entry + "/stat", "utf8");
      const ending = record.lastIndexOf(")");
      const [state, , , session] = record.slice(ending + 2).split(" ");
      if (ending < 0 || !/^[A-Za-z]$/.test(state ?? "") || !/^\d+$/.test(session ?? "")) {
        throw new Error("Unable to verify a Linux process session.");
      }
      if (Number(session) === pid && !["Z", "X", "x"].includes(state)) return true;
    } catch (error) {
      if (!["ENOENT", "ESRCH"].includes(error.code)) throw error;
    }
  }
  return false;
}

export async function retireVisualBrowser(watched, {
  graceful, sessionIsLive = hasLiveBrowserSession, pause = sleep,
  graceMs = 1500, termMs = 2000, killMs = 2000, sessionChecks = 30,
} = {}) {
  if (!watched) return;
  const { child, done } = watched;
  if (!child.pid) return; // spawn failed without creating a process
  const canSignal = () => !watched.closed && child.exitCode === null && child.signalCode === null;
  // Browser.close normally stops the whole controlled session. Its transport
  // may close before an ACK; our proof is process/session exit, not a CDP ACK.
  const finished = () => done.then(() => true);
  if (canSignal() && graceful) {
    await settleWithin(Promise.race([Promise.resolve().then(graceful).catch(() => {}), finished()]), graceMs);
  }
  if (!(await settleWithin(finished(), graceMs)).finished && canSignal()) child.kill("SIGTERM");
  if (!(await settleWithin(finished(), termMs)).finished && canSignal()) child.kill("SIGKILL");
  if (!(await settleWithin(finished(), killMs)).finished) {
    throw new Error("Owned Chromium did not close; retained its disposable profile.");
  }
  for (let check = 0; check < sessionChecks; check++) {
    if (!(await sessionIsLive(child.pid))) return;
    if (check + 1 < sessionChecks) await pause(50);
  }
  throw new Error("Owned Chromium session did not drain; retained its disposable profile.");
}

export async function cleanupVisualSteps(steps) {
  const failures = [];
  for (const step of steps) {
    try { await step(); } catch (error) { failures.push(error); }
  }
  if (failures.length) throw new AggregateError(failures, "Visual fixture cleanup failed.");
}

export async function visualWorkWithCleanup(work, cleanup, recordFailure) {
  let value, primary;
  let failed = false;
  const secondary = [];
  try {
    value = await work();
  } catch (error) {
    failed = true;
    primary = error;
    try { await recordFailure?.(error); } catch (recordError) { secondary.push(recordError); }
  }
  try { await cleanup(); } catch (cleanupError) { secondary.push(cleanupError); }
  if (failed && !secondary.length) throw primary;
  if (failed) {
    throw new AggregateError([primary, ...secondary], "Visual fixture failed; cleanup/reporting also failed.", { cause: primary });
  }
  if (secondary.length) throw secondary[0];
  return value;
}

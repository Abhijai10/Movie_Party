import { EventEmitter } from "node:events";
import { mkdtemp, mkdir, rename, rm, writeFile, readFile } from "node:fs/promises";
import os from "node:os";
import path from "node:path";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  allocateVisualProfile, cleanupVisualSteps, hasLiveBrowserSession, retireVisualBrowser,
  visualWorkWithCleanup, watchBrowser,
} from "./m31b-visual-lifecycle.mjs";

const temp = [];
async function scratch() {
  const dir = await mkdtemp(path.join(os.tmpdir(), "m31b-cleanup-unit-"));
  temp.push(dir);
  return dir;
}
afterEach(async () => {
  vi.useRealTimers();
  for (const dir of temp.splice(0)) await rm(dir, { recursive: true, force: true });
});
function fixtureChild() {
  const child = new EventEmitter();
  child.pid = 99;
  child.exitCode = null;
  child.signalCode = null;
  child.kill = vi.fn();
  const close = () => {
    child.exitCode = 0;
    child.emit("exit", 0, null);
    child.emit("close", 0, null);
  };
  return { child, close, watched: watchBrowser(child) };
}

describe("M31B visual failure and owned Chromium teardown", () => {
  it("does not replace a primary assertion with the cleanup failure and records it first", async () => {
    const visual = new Error("short-window assertion failed");
    const profile = Object.assign(new Error("profile still busy"), { code: "ENOTEMPTY" });
    const order = [];
    const task = visualWorkWithCleanup(
      () => { order.push("visual"); throw visual; },
      () => { order.push("cleanup"); throw profile; },
      (error) => { expect(error).toBe(visual); order.push("evidence"); },
    );
    await expect(task).rejects.toMatchObject({ cause: visual, errors: [visual, profile] });
    expect(order).toEqual(["visual", "evidence", "cleanup"]);
  });

  it("retains visual assertion identity when all cleanup succeeds", async () => {
    const visual = new Error("fixture did not mount");
    await expect(visualWorkWithCleanup(() => { throw visual; }, () => {})).rejects.toBe(visual);
  });

  it("still closes independent resources on cleanup failure", async () => {
    const stop = vi.fn();
    await expect(cleanupVisualSteps([() => { throw new Error("owned browser still live"); }, stop]))
      .rejects.toThrow("Visual fixture cleanup failed.");
    expect(stop).toHaveBeenCalledOnce();
  });

  it("waits for actual child close and leftover writers instead of deleting after a signal", async () => {
    vi.useFakeTimers();
    const { child, close, watched } = fixtureChild();
    const remove = vi.fn();
    const check = vi.fn().mockResolvedValueOnce(true).mockResolvedValueOnce(true).mockResolvedValueOnce(false);
    const retired = retireVisualBrowser(watched, {
      graceful: () => { setTimeout(close, 30); },
      sessionIsLive: check, graceMs: 40, termMs: 40, killMs: 40,
    }).then(remove);
    await vi.advanceTimersByTimeAsync(29);
    expect(remove).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(2);
    expect(check).toHaveBeenCalledOnce();
    expect(remove).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(100);
    await retired;
    expect(remove).toHaveBeenCalledOnce();
    expect(child.kill).not.toHaveBeenCalled();
    expect(check).toHaveBeenNthCalledWith(3, child.pid);
  });

  it("escalates only through the owned child handle and waits after its SIGKILL", async () => {
    vi.useFakeTimers();
    const { child, watched } = fixtureChild();
    const remove = vi.fn();
    child.kill.mockImplementation((signal) => {
      if (signal !== "SIGKILL") return;
      child.signalCode = signal;
      child.emit("exit", null, signal);
      setTimeout(() => child.emit("close", null, signal), 5);
    });
    const cleanup = retireVisualBrowser(watched, {
      sessionIsLive: vi.fn(async () => false), graceMs: 8, termMs: 8, killMs: 8,
    }).then(remove);
    await vi.advanceTimersByTimeAsync(16);
    expect(child.kill.mock.calls).toEqual([["SIGTERM"], ["SIGKILL"]]);
    expect(remove).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(5);
    await cleanup;
    expect(remove).toHaveBeenCalledOnce();
  });

  it("does not authorize profile deletion if an owned session remains live", async () => {
    const { child, close, watched } = fixtureChild();
    close();
    const remove = vi.fn();
    await expect(retireVisualBrowser(watched, {
      sessionIsLive: async () => true, pause: async () => {}, sessionChecks: 3,
    }).then(remove)).rejects.toThrow("session did not drain");
    expect(remove).not.toHaveBeenCalled();
    expect(child.kill).not.toHaveBeenCalled();
  });

  it("recognizes a live Linux process in the detached session but not an inactive zombie", async () => {
    const list = async () => ["100", "101", "self", "102", "103"];
    const read = async (file) => {
      if (file.includes("/100/")) throw Object.assign(new Error("process exited"), { code: "ENOENT" });
      if (file.includes("/101/")) return "101 (reaped) Z 1 101 99 0";
      if (file.includes("/102/")) return "102 (unrelated) t 1 99 102 0";
      return "103 (child with ) punctuation) S 1 200 99 0";
    };
    await expect(hasLiveBrowserSession(99, { platform: "linux", list, read })).resolves.toBe(true);
    await expect(hasLiveBrowserSession(99, {
      platform: "linux", list: async () => ["101", "102"], read,
    })).resolves.toBe(false);
  });

  it("retries only bounded ENOTEMPTY on the same exported profile, without touching siblings", async () => {
    const parent = await scratch();
    const sibling = path.join(parent, "unowned");
    await mkdir(sibling);
    const sentinel = path.join(sibling, "sentinel");
    await writeFile(sentinel, "untouched");
    const remove = vi.fn().mockRejectedValueOnce(Object.assign(new Error("writer"), { code: "ENOTEMPTY" }))
      .mockImplementation(rm);
    const pause = vi.fn(async () => {});
    const profile = await allocateVisualProfile(parent, { remove, pause });
    await profile.remove();
    expect(remove).toHaveBeenCalledTimes(2);
    expect(remove.mock.calls.every(([target]) => target === profile.path)).toBe(true);
    expect(pause).toHaveBeenCalledExactlyOnceWith(50);
    await expect(readFile(sentinel, "utf8")).resolves.toBe("untouched");
  });

  it("does not retry permanent errors or delete a replaced directory", async () => {
    const parent = await scratch();
    const remove = vi.fn(async () => { throw Object.assign(new Error("denied"), { code: "EACCES" }); });
    const profile = await allocateVisualProfile(parent, { remove, pause: async () => {} });
    await expect(profile.remove()).rejects.toThrow("denied");
    expect(remove).toHaveBeenCalledOnce();
    await rename(profile.path, profile.path + "-retired");
    await mkdir(profile.path);
    await expect(profile.remove()).rejects.toThrow("profile was replaced");
    expect(remove).toHaveBeenCalledOnce();
  });
});

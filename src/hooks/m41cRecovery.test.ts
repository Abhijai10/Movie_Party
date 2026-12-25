import { afterEach, describe, expect, it, vi } from "vitest";
import { latestSnapshot } from "./useAppSnapshot";
import { createReconnectingFeed } from "./reconnectingFeed";
import { watchPartyHints } from "./usePartyRevalidation";
import type { AppSnapshot } from "../backend/appRuntime";

function snapshot(revision: number, roomId: string, generation: number): AppSnapshot {
  return { revision, sessionGeneration: generation, room: { roomId, active: true } } as AppSnapshot;
}
function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: () => void;
  const promise = new Promise<T>((yes, no) => { resolve = yes; reject = no; });
  return { promise, resolve, reject };
}
function visibilityFixture() {
  const events = new EventTarget();
  const view = Object.assign(events, { visibilityState: "visible" });
  const network = new EventTarget();
  return { view, network };
}
const flush = async () => { for (let i = 0; i < 10; i++) await Promise.resolve(); };

describe("M41C production desktop lifecycle", () => {
  afterEach(() => { vi.useRealTimers(); });

  it("4.9, 6 and 60-second minimization and wall rollback only reconcile existing native state", async () => {
    vi.useFakeTimers();
    const { view, network } = visibilityFixture();
    const apply = vi.fn();
    const read = vi.fn(() => Promise.resolve(snapshot(1, "room-A", 1)));
    const cleanup = watchPartyHints("room-A", 1, read, apply, view as unknown as Document, network as unknown as Window);
    for (const elapsed of [4900, 6000, 60000]) {
      view.visibilityState = "hidden";
      view.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(elapsed);
      expect(read).toHaveBeenCalledTimes(apply.mock.calls.length);
      vi.setSystemTime(Date.now() - elapsed * 2);
      view.visibilityState = "visible";
      view.dispatchEvent(new Event("visibilitychange"));
      await flush();
    }
    expect(read).toHaveBeenCalledTimes(3);
    expect(apply).toHaveBeenCalledTimes(3);
    network.dispatchEvent(new Event("offline"));
    network.dispatchEvent(new Event("online"));
    await flush();
    expect(read).toHaveBeenCalledTimes(4); // collapsed simultaneous hints
    cleanup();
    view.dispatchEvent(new Event("visibilitychange"));
    network.dispatchEvent(new Event("online"));
    expect(read).toHaveBeenCalledTimes(4);
  });

  it("hidden room replacement retires listeners and late refresh even when a former room result arrives after join", async () => {
    const { view, network } = visibilityFixture();
    const oldRead = deferred<AppSnapshot>();
    const oldApply = vi.fn(), nextApply = vi.fn();
    const oldStop = watchPartyHints("room-A", 1, () => oldRead.promise, oldApply, view as unknown as Document, network as unknown as Window);
    network.dispatchEvent(new Event("online"));
    view.visibilityState = "hidden";
    view.dispatchEvent(new Event("visibilitychange"));
    oldStop();
    const next = vi.fn().mockResolvedValue(snapshot(3, "room-B", 2));
    const stop = watchPartyHints("room-B", 2, next, nextApply, view as unknown as Document, network as unknown as Window);
    view.visibilityState = "visible";
    view.dispatchEvent(new Event("visibilitychange"));
    await flush();
    oldRead.resolve(snapshot(100, "room-A", 1));
    await flush();
    expect(oldApply).not.toHaveBeenCalled();
    expect(nextApply).toHaveBeenCalledTimes(1);
    expect(next).toHaveBeenCalledTimes(1);
    stop();
  });

  it("allows initial state after subscription failure, bounded retries and post-subscription authority read", async () => {
    vi.useFakeTimers();
    const start = createReconnectingFeed<AppSnapshot>();
    let latest: AppSnapshot | null = null;
    const status = vi.fn(), dispose = vi.fn();
    let push: (s: AppSnapshot) => void = () => {};
    const listen = vi.fn<(callback: (s: AppSnapshot) => void) => Promise<() => void>>()
      .mockRejectedValueOnce(new Error("fixture subscribe refused"))
      .mockImplementation(cb => { push = cb; return Promise.resolve(dispose); });
    const late = deferred<AppSnapshot>();
    const read = vi.fn<() => Promise<AppSnapshot>>()
      .mockResolvedValueOnce(snapshot(1, "A", 1))
      .mockReturnValueOnce(late.promise);
    const cleanup = start(read, listen, v => { latest = latestSnapshot(latest, v); }, status);
    await flush();
    expect(latest).toEqual(snapshot(1, "A", 1));
    expect(status).toHaveBeenLastCalledWith(true);
    await vi.advanceTimersByTimeAsync(249);
    expect(listen).toHaveBeenCalledTimes(1);
    await vi.advanceTimersByTimeAsync(1);
    expect(listen).toHaveBeenCalledTimes(2);
    push(snapshot(3, "B", 2));
    late.resolve(snapshot(2, "A", 1));
    await flush();
    expect(latest).toEqual(snapshot(3, "B", 2));
    expect(status).toHaveBeenLastCalledWith(false);
    expect(read).toHaveBeenCalledTimes(2);
    cleanup();
    expect(dispose).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
  });

  it("independent initial read failure retries while listening, no stale read overrides fresh push", async () => {
    vi.useFakeTimers();
    const start = createReconnectingFeed<AppSnapshot>();
    let push: (value: AppSnapshot) => void = () => {};
    const current = deferred<AppSnapshot>();
    const read = vi.fn<() => Promise<AppSnapshot>>()
      .mockRejectedValueOnce(new Error("fixture read refused"))
      .mockReturnValueOnce(current.promise)
      .mockResolvedValue(snapshot(2, "A", 1));
    let latest: AppSnapshot | null = null;
    const health = vi.fn();
    const stop = start(read, cb => { push = cb; return Promise.resolve(() => {}); }, value => {
      latest = latestSnapshot(latest, value);
    }, health);
    await flush();
    push(snapshot(3, "B", 2));
    current.resolve(snapshot(1, "A", 1));
    await flush();
    expect(latest).toEqual(snapshot(3, "B", 2));
    expect(health).toHaveBeenLastCalledWith(false);
    stop();
    expect(vi.getTimerCount()).toBe(0);
  });

  it("serializes unresolved registration through rapid remount and drops old callbacks", async () => {
    vi.useFakeTimers();
    const start = createReconnectingFeed<AppSnapshot>();
    const firstRegistration = deferred<() => void>();
    let oldPush: (s: AppSnapshot) => void = () => {};
    let newPush: (s: AppSnapshot) => void = () => {};
    const oldApply = vi.fn(), nextApply = vi.fn(), firstStop = vi.fn(), secondStop = vi.fn();
    const firstListen = vi.fn((cb: (s: AppSnapshot) => void) => { oldPush = cb; return firstRegistration.promise; });
    const nextListen = vi.fn((cb: (s: AppSnapshot) => void) => { newPush = cb; return Promise.resolve(secondStop); });
    const oldCleanup = start(() => Promise.resolve(snapshot(1, "A", 1)), firstListen, oldApply);
    await flush();
    oldCleanup();
    const newCleanup = start(() => Promise.resolve(snapshot(2, "B", 2)), nextListen, nextApply);
    await flush();
    expect(nextListen).not.toHaveBeenCalled();
    oldApply.mockClear();
    oldPush(snapshot(9, "A", 1));
    firstRegistration.resolve(firstStop);
    await flush();
    expect(firstStop).toHaveBeenCalledTimes(1);
    expect(nextListen).toHaveBeenCalledTimes(1);
    expect(oldApply).not.toHaveBeenCalled();
    nextApply.mockClear();
    oldPush(snapshot(100, "A", 1));
    newPush(snapshot(3, "B", 2));
    expect(nextApply).toHaveBeenCalledTimes(1);
    newCleanup();
    expect(secondStop).toHaveBeenCalledTimes(1);
    expect(vi.getTimerCount()).toBe(0);
  });
});

import { describe, expect, it } from "vitest";
import type { AppSnapshot } from "../backend/appRuntime";
import { newestInviteQueue } from "../invites/useNativeInvites";
import { latestSnapshot } from "./useAppSnapshot";

const snapshot = (revision: number, sessionGeneration: number, screen: string): AppSnapshot =>
  ({ revision, sessionGeneration, screen }) as AppSnapshot;

describe("M31A async result ordering", () => {
  it("does not let the delayed first read overwrite a pushed event", async () => {
    let state: AppSnapshot | null = null;
    const initial = snapshot(2, 0, "HOME");
    const event = snapshot(3, 1, "LOBBY");
    let finishInitial!: (value: AppSnapshot) => void;
    const read = new Promise<AppSnapshot>((resolve) => { finishInitial = resolve; });
    const applied = read.then((next) => { state = latestSnapshot(state, next); });
    state = latestSnapshot(state, event);
    finishInitial(initial);
    await applied;
    expect(state).toBe(event);
  });

  it("refuses an old command after joining a new room and accepts the next current event", () => {
    const old = snapshot(7, 1, "CINEMA");
    const current = snapshot(8, 2, "LOBBY");
    const newest = snapshot(9, 2, "READY_CHECK");
    expect(latestSnapshot(current, old)).toBe(current);
    expect(latestSnapshot(current, current)).toBe(current);
    expect(latestSnapshot(current, newest)).toBe(newest);
  });

  it("retains process revision ordering across runtime reinitialization and accepts a fresh webview baseline", () => {
    const preReset = snapshot(700, 179, "CINEMA");
    const runtimeReset = snapshot(701, 0, "HOME");
    const webviewAfterProcessRestart = snapshot(1, 0, "HOME");
    expect(latestSnapshot(preReset, runtimeReset)).toBe(runtimeReset);
    expect(latestSnapshot(runtimeReset, preReset)).toBe(runtimeReset);
    expect(latestSnapshot(null, webviewAfterProcessRestart)).toBe(webviewAfterProcessRestart);
  });

  it("cannot resurrect an acknowledged invitation with a late read", () => {
    const stale = { revision: 1, links: [{ id: 1, url: "movieparty://friend/fixture" }] };
    const confirmed = { revision: 2, links: [] };
    expect(newestInviteQueue(stale, confirmed)).toBe(confirmed);
    expect(newestInviteQueue(confirmed, stale)).toBe(confirmed);
  });
});

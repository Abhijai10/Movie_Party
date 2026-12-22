import { describe, expect, it } from "vitest";
import { hasCurrentQuorum } from "./readyQuorum";

const ready = { connected: true, mediaReady: true };
const slow = { connected: true, mediaReady: false };
const away = { connected: false, mediaReady: true };

describe("ready check projection", () => {
  it("does not enable start from a stale or unacknowledged local vote", () => {
    for (const phase of ["idle", "pending", "retracting", "retracted", "rejected", "invalidated", "waitingForMedia"]) {
      expect(hasCurrentQuorum(phase, [ready, ready])).toBe(false);
    }
  });
  it("requires every connected seat, not a disconnected or slow last voter", () => {
    expect(hasCurrentQuorum("accepted", [ready, away])).toBe(false);
    expect(hasCurrentQuorum("accepted", [ready, ready, slow, ready])).toBe(false);
    expect(hasCurrentQuorum("accepted", [ready, ready, away])).toBe(true);
  });
});

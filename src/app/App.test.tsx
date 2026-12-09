import { describe, expect, it } from "vitest";
import { App } from "./App";
import { debugHudRows, lastCorrectionSummary } from "../components/DebugHud";
import type { AppSnapshot } from "../backend/appRuntime";

describe("App", () => {
  it("is configured for the Movie Party foundation", () => {
    expect(App).toBeTypeOf("function");
  });
});

describe("M2B sync diagnostics panel", () => {
  const snapshot = {
    provider: { providerId: null },
    network: { rttMs: 42, path: "Direct", goodputBps: 8_000_000 },
    buffer: { guestBufferAheadMs: 30_000 },
    call: {
      status: "idle",
      camera: { width: 0, fps: 0, targetBitrateBps: 0 },
    },
    sync: {
      roomState: "PLAYING",
      strictSyncPaused: false,
      positionMs: 65_432,
      estimatedDriftMs: 180,
      clockCalibrated: true,
      correctionCount: 3,
      recentCorrections: [
        {
          atHostMonoUs: 9_000,
          driftMs: 412,
          action: "micro_seek",
          targetPositionMs: 61_020,
          rateMilli: 0,
        },
      ],
      pendingOperation: null,
    },
  } as unknown as AppSnapshot;

  it("exposes position, drift, RTT, buffer, corrections and sync state", () => {
    const rows = debugHudRows(snapshot);
    const values = Object.fromEntries(rows);
    expect(values["Room"]).toBe("PLAYING");
    expect(values["Position"]).toContain("00:01:05.432");
    expect(values["Drift"]).toBe("180 ms");
    expect(values["Clock"]).toBe("calibrated");
    expect(values["Corrections"]).toBe("3");
    expect(values["RTT"]).toBeDefined();
    expect(values["Guest Buf"]).toBeDefined();
  });

  it("summarises the newest correction and hides the row when none applied", () => {
    expect(lastCorrectionSummary(snapshot)).toBe("micro_seek → 00:01:01.020 (+412 ms)");
    expect(
      lastCorrectionSummary({
        ...snapshot,
        sync: { ...snapshot.sync, recentCorrections: [] },
      }),
    ).toBeNull();
  });

  it("never includes media paths, urls or credentials in the rows", () => {
    const text = JSON.stringify(debugHudRows(snapshot));
    expect(text).not.toMatch(/file:|\/Users\/|mp4|key|token|password/i);
  });
});

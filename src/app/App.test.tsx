import { readFileSync } from "node:fs";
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
    playback: { adapter: "nativeLibmpv" },
    player: {
      state: "PLAYING",
      positionMs: 65_000,
      durationMs: 90_000,
      volume: 1,
      playbackRate: 1,
      bufferedAheadMs: null,
      errorMessage: null,
      presentation: {
        mode: "EMBEDDED_NATIVE",
        platform: "macOS",
        bridge: "CALayer",
        resizeManaged: true,
        ipcManaged: true,
        lifecycleManaged: true,
        message: "",
      },
    },
    playerTracks: null,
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

  it("M17A: shows the build, adapter and the tracks libmpv actually reports", () => {
    const live = {
      ...snapshot,
      buildSha: "abc123def4567890",
      playback: { adapter: "nativeLibmpv" },
      player: {
        state: "PLAYING",
        positionMs: 12_000,
        bufferedAheadMs: 4_000,
      },
      playerTracks: {
        audio: [
          { id: 1, kind: "audio", language: "eng", title: null, codec: "aac" },
          { id: 2, kind: "audio", language: "hin", title: null, codec: "aac" },
        ],
        subtitles: [
          { id: 3, kind: "subtitle", language: "eng", title: null, codec: "subrip" },
        ],
        selectedAudio: 2,
        selectedSubtitle: 3,
      },
    } as unknown as AppSnapshot;

    const values = Object.fromEntries(debugHudRows(live));
    expect(values["Build"]).toBe("abc123def456");
    expect(values["Adapter"]).toBe("nativeLibmpv");
    expect(values["Player"]).toContain("00:00:12");
    expect(values["Buffer"]).toBe("4000 ms");
    expect(values["Audio"]).toBe("hin");
    expect(values["Subtitles"]).toBe("eng");
    expect(values["Sub tracks"]).toBe("eng subrip");
    expect(values["Goodput"]).toBe("8.0 Mbps");
  });

  it("M17A: subtitles off and no loaded media are reported as such, not guessed", () => {
    const idle = {
      ...snapshot,
      sync: { ...snapshot.sync, roomState: "IDLE" },
    };
    const values = Object.fromEntries(debugHudRows(idle));
    expect(values["Subtitles"]).toBe("off");
    expect(values["Sub tracks"]).toBe("none");
    expect(values["Build"]).toBe("unknown");
  });
});

/**
 * Opened as a plain web page (no Tauri bridge), `/` renders only the
 * runtime gate: a status region with the web-build message and nothing to
 * focus. A browser step that presses Tab without a target looks up the body
 * element, and there is no focusable control here for a keyboard step to
 * land on — keyboard journeys belong to a page that has controls.
 */
describe("web-preview runtime gate", () => {
  const main = readFileSync("src/main.tsx", "utf8");
  const gateStart = main.indexOf('className="runtime-required"');
  const gate = main.slice(gateStart, main.indexOf("</div>", gateStart));

  it("is chosen only when the Tauri bridge is absent", () => {
    expect(gateStart).toBeGreaterThan(-1);
    expect(main).toContain('"__TAURI_INTERNALS__" in window');
    expect(main.indexOf('"__TAURI_INTERNALS__" in window')).toBeLessThan(gateStart);
  });

  it("announces the web build as a status region and offers no focusable control", () => {
    expect(gate).toContain('role="status"');
    expect(gate).toContain("This preview is the web build");
    expect(gate).toMatch(/<h1>Movie Party<\/h1>/);
    expect(gate).not.toMatch(/<(button|a|input|select|textarea)\b/i);
    expect(gate).not.toMatch(/\btabindex\b/i);
  });
});

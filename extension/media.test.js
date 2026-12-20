// The media contract between the page and the report the app receives.
//
// `probeMedia` and `applyMediaCommand` need a real DOM (tests/ui/media-probe.html
// drives them in a browser); what is checked here is everything around them: the
// command a reply is allowed to carry, the fields a probe turns into, and the
// closed vocabulary a refusal may use.

import { describe, expect, it } from "vitest";
import {
  COMMAND_ERRORS,
  ackFromOutcome,
  parseCommand,
  reportFromProbe,
} from "./core/media.js";

describe("companion media contract", () => {
  it("accepts only a command it can acknowledge", () => {
    expect(parseCommand({ command: { id: 3, action: "pause" } })).toEqual({
      id: 3,
      action: "pause",
      positionMs: null,
      documentId: null,
      durationMs: null,
    });
    expect(parseCommand({ command: { id: 4, action: "seek", positionMs: 61_000 } })).toEqual({
      id: 4,
      action: "seek",
      positionMs: 61_000,
      documentId: null,
      durationMs: null,
    });
    for (const reply of [
      null,
      {},
      { command: null },
      { command: { action: "pause" } },
      { command: { id: 0, action: "pause" } },
      { command: { id: -1, action: "pause" } },
      { command: { id: 1.5, action: "pause" } },
      { command: { id: 1, action: "load" } },
      { command: { id: 1, action: "setRate" } },
      { command: { id: 1, action: "" } },
      "command",
    ]) {
      expect(parseCommand(reply), JSON.stringify(reply)).toBeNull();
    }
  });

  it("turns a probe into the signed report fields", () => {
    const fields = reportFromProbe({
      ok: true,
      url: "https://www.netflix.com/watch/1",
      title: "A Real Series",
      count: 2,
      media: {
        positionMs: 95_000,
        durationMs: 1_800_000,
        bufferMs: 12_000,
        readyState: 4,
        paused: false,
        ended: false,
        seeking: true,
        muted: false,
        rate: 1,
      },
      fullscreen: true,
      pictureInPicture: false,
    });
    expect(fields).toEqual({
      url: "https://www.netflix.com/watch/1",
      title: "A Real Series",
      mediaCount: 2,
      fullscreen: true,
      pictureInPicture: false,
      positionMs: 95_000,
      durationMs: 1_800_000,
      bufferMs: 12_000,
      readyState: 4,
      paused: false,
      ended: false,
      seeking: true,
    });
  });

  it("reports no player as no player, never as a zeroed one", () => {
    const fields = reportFromProbe({
      ok: true,
      url: "https://www.netflix.com/watch/1",
      title: "",
      count: 0,
      media: null,
      fullscreen: false,
      pictureInPicture: false,
    });
    expect(fields.mediaCount).toBe(0);
    expect(fields).not.toHaveProperty("positionMs");
    expect(fields).not.toHaveProperty("durationMs");
    // A page that could not be read at all says even less.
    expect(reportFromProbe(null)).toEqual({ mediaCount: 0 });
    expect(reportFromProbe({ ok: false })).toEqual({ mediaCount: 0 });
  });

  it("acknowledges an applied command and refuses in a closed vocabulary", () => {
    expect(ackFromOutcome(9, { ok: true, positionMs: 1_000 })).toEqual({ appliedCommand: 9 });
    for (const reason of COMMAND_ERRORS) {
      expect(ackFromOutcome(9, { ok: false, reason })).toEqual({ answeredCommand: 9, commandError: reason });
    }
    // Anything the page invents is not forwarded: the app maps copy from a fixed
    // set, so an unknown reason becomes the honest generic one.
    expect(ackFromOutcome(9, { ok: false, reason: "<script>" })).toEqual({
      answeredCommand: 9,
      commandError: "NotReady",
    });
    expect(ackFromOutcome(9, undefined)).toEqual({ answeredCommand: 9, commandError: "NotReady" });
  });
});

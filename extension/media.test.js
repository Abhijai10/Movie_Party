// The media contract between the page and the report the app receives.
//
// `probeMedia` and `applyMediaCommand` need a real DOM (tests/ui/media-probe.html
// drives them in a browser); what is checked here is everything around them: the
// command a reply is allowed to carry, the fields a probe turns into, and the
// closed vocabulary a refusal may use.

import { describe, expect, it, vi } from "vitest";
import {
  COMMAND_ERRORS,
  ackFromOutcome,
  applyMediaCommand,
  probeMedia,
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
      mediaEpoch: null, operationNonce: null,
    });
    expect(parseCommand({ command: { id: 4, action: "seek", positionMs: 61_000 } })).toEqual({
      id: 4,
      action: "seek",
      positionMs: 61_000,
      documentId: null,
      durationMs: null,
      mediaEpoch: null, operationNonce: null,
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
    expect(ackFromOutcome(9, { ok: true, positionMs: 1_000 })).toEqual({ answeredCommand: 9, commandError: "NotReady" });
    expect(ackFromOutcome(9, { ok: true, positionMs: 1_000, mediaEpoch: "source-epoch",
      operationNonce: "fixture-operation", observedFromMs: 1000, observedForMs: 150
    })).toEqual({ appliedCommand: 9, mediaEpoch: "source-epoch", operationNonce: "fixture-operation",
      observedFromMs: 1000, observedForMs: 150 });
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

it("M41H refuses gap, stuck, replacement and ambiguous media; real observations settle", async () => {
  vi.useFakeTimers();
  vi.stubGlobal("__moviePartyCompanionPlayers", undefined);
  vi.stubGlobal("__moviePartyCompanionDocument", undefined);
  vi.stubGlobal("__moviePartyCompanionEpoch", undefined);
  vi.stubGlobal("location", { href: "https://owned.example/fixture" });
  let time = 5, held = false, assignments = 0, number = 0;
  const el = {
    tagName: "VIDEO", duration: 120, readyState: 4, paused: true, seeking: false, ended: false,
    currentSrc: "https://owned.example/finite.mp4", srcObject: null, mediaKeys: null,
    buffered: { length: 0 }, seekable: { length: 2, start: i => i ? 90 : 0, end: i => i ? 120 : 30 },
    getBoundingClientRect: () => ({ width: 800, height: 450 }),
    get currentTime() { return time; },
    set currentTime(value) {
      // Actual owned Chromium drops to HAVE_METADATA during a native seek,
      // before returning to HAVE_ENOUGH_DATA on the same document/source.
      assignments++; this.seeking = true; this.readyState = 1;
      time = value; // assignment alone is NOT proof the decoder settled
      if (!held) setTimeout(() => { this.seeking = false; this.readyState = 4; }, 50);
    },
    pause() { this.paused = true; }, play() { this.paused = false; return Promise.resolve(); },
  };
  vi.stubGlobal("document", { title: "Fixture", querySelectorAll: () => [el] });
  const apply = (action, target, initial = probeMedia(), nonce = "fixture-operation-" + (++number)) =>
    applyMediaCommand(action, target, initial.documentId, initial.url, 120000, initial.mediaEpoch, nonce);
  try {
    const initial = probeMedia();
    expect(initial.mediaEpoch).toBeTruthy();
    expect((await apply("seek", 60000)).ok).toBe(false);
    expect(assignments).toBe(0);
    el.readyState = 1;
    expect((await apply("seek", 100000)).ok).toBe(false);
    expect(assignments).toBe(0);
    el.readyState = 4;
    let completed = false;
    const seek = apply("seek", 100000).then(value => { completed = true; return value; });
    await vi.advanceTimersByTimeAsync(25);
    expect(el.readyState).toBe(1);
    expect(probeMedia().mediaEpoch).toBe(initial.mediaEpoch);
    expect(completed).toBe(false); // pending while real decoder has only metadata
    await vi.advanceTimersByTimeAsync(275);
    expect(await seek).toMatchObject({ok:true,positionMs:100000,mediaEpoch:initial.mediaEpoch});
    expect(el.readyState).toBe(4);
    expect(el.seeking).toBe(false);
    const pause = apply("pause", null);
    await vi.advanceTimersByTimeAsync(200);
    expect(await pause).toMatchObject({ok:true,observedFromMs:100000});
    held = true;
    const stuck = apply("seek", 20000);
    await vi.advanceTimersByTimeAsync(3100);
    expect((await stuck).ok).toBe(false);
    held = false; el.seeking = false; el.readyState = 4;
    const old = probeMedia();
    const changed = apply("seek", 20000, old);
    el.currentSrc = "https://owned.example/second.mp4";
    await vi.advanceTimersByTimeAsync(300);
    expect((await changed).ok).toBe(false);
    expect(probeMedia().mediaEpoch).not.toBe(old.mediaEpoch);
    const before = assignments;
    for (const source of ["blob:https://owned.example/opaque", "", "data:video/mp4,opaque"]) {
      el.currentSrc = source;
      expect(probeMedia().mediaEpoch).toBeNull();
      expect((await apply("seek", 20000)).ok).toBe(false);
    }
    el.currentSrc = "https://owned.example/finite.mp4";
    el.srcObject = {};
    expect(probeMedia().mediaEpoch).toBeNull();
    el.srcObject = null;
    el.mediaKeys = {};
    expect(probeMedia().mediaEpoch).toBeNull();
    expect(assignments).toBe(before);
  } finally {
    vi.unstubAllGlobals(); vi.useRealTimers();
  }
});

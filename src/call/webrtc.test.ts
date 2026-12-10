import { describe, expect, it } from "vitest";
import {
  buildCallMediaIntent,
  cameraToggleAction,
  microphoneToggleAction,
  summarizeIcePath,
} from "./webrtc";

describe("buildCallMediaIntent", () => {
  it("requests both track kinds for VIDEO_VOICE (mode drives acquisition, not the enabled state)", () => {
    // PRD §41: toggles are local track.enabled flips. A camera enabled
    // mid-session must already have a track to enable — re-acquiring
    // would need a renegotiation — so VIDEO_VOICE acquires video even
    // when the camera starts disabled.
    const intent = buildCallMediaIntent("VIDEO_VOICE");

    expect(intent.audio).toBe(true);
    expect(intent.video).toEqual({
      width: { ideal: 640, max: 640 },
      height: { ideal: 360, max: 360 },
      frameRate: { ideal: 15, max: 20 },
    });
  });

  it("supports voice only and off modes", () => {
    expect(buildCallMediaIntent("VOICE_ONLY")).toEqual({
      audio: true,
      video: false,
    });
    expect(buildCallMediaIntent("OFF")).toEqual({
      audio: false,
      video: false,
    });
  });
});

describe("F29 — the camera toggle must change hardware state, not just mute", () => {
  it("RELEASES the device when the camera is turned off", () => {
    // `track.enabled = false` keeps the device open, so the OS camera
    // indicator stays lit while the UI claims the camera is off.
    expect(cameraToggleAction(true, false)).toBe("release");
    expect(cameraToggleAction(false, false)).toBe("release");
  });

  it("re-acquires when the camera is turned on with no live track", () => {
    expect(cameraToggleAction(false, true)).toBe("acquire");
  });

  it("only re-enables a track that is still live", () => {
    expect(cameraToggleAction(true, true)).toBe("enable-existing");
  });

  it("never reports an 'off' toggle as a mere mute", () => {
    // The regression: off used to resolve to a track.enabled flip.
    expect(cameraToggleAction(true, false)).not.toBe("enable-existing");
  });
});

describe("M8A — the microphone toggle is a capture control too", () => {
  it("releases on mute and re-acquires on unmute", () => {
    expect(microphoneToggleAction(true, false)).toBe("release");
    expect(microphoneToggleAction(false, true)).toBe("acquire");
    expect(microphoneToggleAction(true, true)).toBe("enable-existing");
  });
});

describe("M8A — ICE path summary for the tailnet", () => {
  // Chrome-style report: the transport names the selected pair by id.
  const chromeReport = {
    selectedCandidatePairId: "PAIR-1",
    "PAIR-1": {
      type: "candidate-pair",
      id: "PAIR-1",
      state: "succeeded",
      selected: false,
      localCandidateId: "CAND-1",
      currentRoundTripTime: 0.0185,
      packetsSent: 512,
    },
    "CAND-1": {
      type: "local-candidate",
      id: "CAND-1",
      candidateType: "host",
      protocol: "udp",
      address: "100.64.0.12",
    },
  };

  // Firefox/Safari-style report: the pair is marked selected.
  const safariReport = {
    "PAIR-2": {
      type: "candidate-pair",
      state: "succeeded",
      selected: true,
      localCandidateId: "CAND-2",
      currentRoundTripTime: 0.03,
      packetsSent: 16,
    },
    "CAND-2": {
      type: "local-candidate",
      candidateType: "host",
      protocol: "udp",
      address: "192.168.1.44",
    },
  };

  it("reads the selected pair and recognises the Tailscale 100.64/10 interface", () => {
    const summary = summarizeIcePath(chromeReport);
    expect(summary.candidateType).toBe("host");
    expect(summary.protocol).toBe("udp");
    expect(summary.roundTripTimeMs).toBe(19);
    expect(summary.packetsSent).toBe(512);
    expect(summary.isTailscaleInterface).toBe(true);
  });

  it("reports a LAN address as not-Tailscale rather than guessing", () => {
    const summary = summarizeIcePath(safariReport);
    expect(summary.isTailscaleInterface).toBe(false);
    expect(summary.roundTripTimeMs).toBe(30);
  });

  it("is honest when no pair is realized yet", () => {
    const summary = summarizeIcePath({});
    expect(summary.candidateType).toBe("unknown");
    expect(summary.isTailscaleInterface).toBe(false);
    expect(summary.roundTripTimeMs).toBe(null);
  });
});

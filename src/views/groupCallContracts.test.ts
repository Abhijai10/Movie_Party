import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const CINEMA = readFileSync(new URL("./CinemaView.tsx", import.meta.url), "utf8");
const MODES = readFileSync(new URL("../components/mp/RoomModeControls.tsx", import.meta.url), "utf8");
const YOUTUBE = readFileSync(new URL("../youtube/YoutubeRuntime.tsx", import.meta.url), "utf8");
const HOOK = readFileSync(new URL("../call/useRoomCall.ts", import.meta.url), "utf8");
const SHELL = readFileSync(new URL("../components/AppShell.tsx", import.meta.url), "utf8");
const MESH = readFileSync(new URL("../call/peerMesh.ts", import.meta.url), "utf8");
const STRIP = readFileSync(
  new URL("../overlays/GroupCallStrip.tsx", import.meta.url),
  "utf8",
);

describe("M19C — the group call is wired, not just available", () => {
  it("owns exactly one room call above all views, including their playback and audio remounts", () => {
    expect(SHELL.match(/useRoomCall\(/g)).toHaveLength(1);
    expect(SHELL.match(/call=\{roomCall\}/g)).toHaveLength(3);
    expect(SHELL).toContain("<RoomCallAudio peers={roomCall.peers} listening={roomCall.listening} />");
    expect(HOOK).toContain("startPeerMesh(");
    expect(HOOK).toContain(".mesh.reconcile(members");
    expect(CINEMA).not.toContain("startPeerMesh(");
  });

  it("routes authenticated room signals only to a still-seated sender and to this receiver", () => {
    expect(HOOK).toContain("!seated.has(signal.fromDeviceId)");
    expect(HOOK).toContain("signal.toDeviceId !== self");
    expect(HOOK).toContain("mesh.applySignal(");
    expect(HOOK).toContain("submitCallSignal(signal, deviceId, generation, captureRevision)");
    expect(MESH).toContain("onSignal: (toDeviceId: string, signal: MeshSignal) => void");
  });

  it("settles explicit device intent without letting a newer unrelated snapshot discard its receipt", () => {
    expect(HOOK).toContain("pending.current.get(kind) !== request || current.current.scope !== scope");
    expect(HOOK).not.toContain("|| !apply(next)");
    expect(HOOK).toContain("authorizeCallCapture(kind,generation,revision)");
    expect(HOOK).toMatch(/apply\(next\);\s*const accepted = !next\.privacyMode/);
  });

  it("shares one capture across every connection", () => {
    expect(MESH.match(/acquireRealCallMedia\(/g)?.length).toBeGreaterThanOrEqual(1);
    // Capture happens in startPeerMesh, once, before any link exists.
    const start = MESH.indexOf("export async function startPeerMesh");
    const firstLink = MESH.indexOf("createMoviePartyPeerConnection()");
    expect(MESH.indexOf("acquireRealCallMedia(", start)).toBeGreaterThan(start);
    expect(MESH.indexOf("acquireRealCallMedia(", start)).toBeLessThan(firstLink);
  });

  it("shows the group strip only when there is more than one pair", () => {
    expect(CINEMA).toContain("!isSocialHiddenMode && callPeers.length > 1 ?");
    expect(CINEMA).toContain("<GroupCallStrip");
    expect(STRIP).toContain('aria-label="Group call"');
    expect(STRIP).toContain("<CallVideoSurface");
    const sharedVideo = readFileSync(new URL("../call/CallVideoSurface.tsx",import.meta.url),"utf8");
    expect(sharedVideo).toContain("video.srcObject=stream");
    expect(sharedVideo).toContain("video.srcObject=null");
    expect(sharedVideo).toContain("muted autoPlay playsInline");
  });

  it("aborts a pending or live capture in the owned call and retains native sender guards", () => {
    expect(HOOK).toContain("signal: controller.signal");
    expect(HOOK).toContain("controller.abort()");
    expect(MODES).toContain('mode === "privacy" && entering ? suspend()');
    expect(MODES).toContain("restoreListener?.()");
    expect(HOOK).toContain("privacyEntry.current || current.current.scope !== scope");
    expect(HOOK).toMatch(/if\s*\(pending\.current\.has\(kind\)\)\s*\{[\s\S]{0,180}pending\.current\.delete\(kind\)/);
    expect(HOOK).toContain("snapshot.call.captureRevision ?? 0");
    expect(MESH).toContain('"MP-CALL-013"');
    expect(MESH).toContain("iceRestartAttempted");
    expect(MESH).toContain("stopCallStream");
  });

  it("keeps fullscreen at the trusted room shell rather than the playback iframe", () => {
    expect(MODES).toContain("main.setFullscreen(!(await main.isFullscreen()))");
    expect(YOUTUBE).not.toContain("allowFullScreen");
    expect(YOUTUBE).toContain("camera 'none'; microphone 'none'; fullscreen 'none'; picture-in-picture 'none'");
  });

  it("gates video on the measured capacity without applying that gate to voice", () => {
    expect(HOOK).toContain("callCapacityAdvice({");
    expect(HOOK).toContain("partyCameraAllowed({");
    expect(HOOK).toContain("setLocalTracksEnabled(effectiveCamera, mic");
    expect(HOOK).toContain("microphoneEnabled: false, cameraEnabled: false, explicitDevices: true");
  });
});

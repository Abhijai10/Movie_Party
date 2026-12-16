import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

const CINEMA = readFileSync(new URL("./CinemaView.tsx", import.meta.url), "utf8");
const MESH = readFileSync(new URL("../call/peerMesh.ts", import.meta.url), "utf8");
const STRIP = readFileSync(
  new URL("../overlays/GroupCallStrip.tsx", import.meta.url),
  "utf8",
);

describe("M19C — the group call is wired, not just available", () => {
  it("CinemaView runs the mesh and reconciles its roster", () => {
    expect(CINEMA).toContain("startPeerMesh(");
    expect(CINEMA).toContain("mesh.reconcile(");
    expect(CINEMA).toContain("setCallPeers(mesh.peers())");
    expect(CINEMA).not.toContain("startRealCallSession(");
  });

  it("routes every snapshot signal by its sender", () => {
    expect(CINEMA).toContain("signal.fromDeviceId ?? solePeerId");
    expect(CINEMA).toContain("mesh.applySignal({");
    expect(CINEMA).toContain("asCallSignalType(signal.signalType)");
    // The old role-filtered single-stream cursor must not come back.
    expect(CINEMA).not.toContain("nextPendingSignals(");
  });

  it("targets the member the signal is for", () => {
    expect(CINEMA).toContain("submitCallSignal(signal, toDeviceId)");
    expect(MESH).toContain("onSignal: (toDeviceId: string, signal: MeshSignal) => void");
  });

  it("shares one capture across every connection", () => {
    expect(MESH.match(/acquireRealCallMedia\(/g)?.length).toBeGreaterThanOrEqual(1);
    // Capture happens in startPeerMesh, once, before any link exists.
    const start = MESH.indexOf("export async function startPeerMesh");
    const firstLink = MESH.indexOf("createMoviePartyPeerConnection()");
    expect(MESH.indexOf("acquireRealCallMedia(", start)).toBeLessThan(firstLink);
  });

  it("shows the group strip only when there is more than one pair", () => {
    expect(CINEMA).toContain("callPeers.length > 1 ?");
    expect(CINEMA).toContain("<GroupCallStrip");
    expect(STRIP).toContain('aria-label="Group call"');
    expect(STRIP).toContain("element.srcObject = stream");
  });

  it("aborts a pending capture startup when the call tears down for Privacy Mode", () => {
    expect(CINEMA).toContain("signal: captureAbort.signal");
    expect(CINEMA).toContain("captureAbort.abort()");
    expect(CINEMA).toContain("const isPrivacyMode = snapshot.privacyMode");
  });

  it("names the failing pair instead of failing the party", () => {
    expect(CINEMA).toContain("The rest of the party continues");
    expect(MESH).toContain('"MP-CALL-013"');
    expect(MESH).toContain("iceRestartAttempted");
  });

  it("gates video on the measured capacity without cutting voice", () => {
    expect(CINEMA).toContain("callCapacityAdvice({");
    expect(CINEMA).toContain("callCapacityNote(");
    expect(CINEMA).toContain("effectiveCameraEnabled");
  });

  it("asks the capacity model before a group's camera opens", () => {
    expect(CINEMA).toContain("partyCameraAllowed(");
    // The pre-M13 fallback that opened a group's camera on a snapshot with no
    // capacity field at all.
    expect(CINEMA).not.toContain("snapshot.room.partyCapacity == null ||");
    // The gate reaches capture, and the microphone never goes through it.
    expect(CINEMA).toContain("cameraEnabled: effectiveCameraEnabled");
    expect(CINEMA).toContain("microphoneEnabled: localMicrophoneEnabled");
  });

  it("applies mute, camera and privacy across every pair", () => {
    expect(CINEMA).toContain("setLocalTracksEnabled(");
    expect(CINEMA).toContain("isPrivacyMode ||");
    expect(MESH).toContain("for (const link of links.values())");
    expect(MESH).toContain("stopCallStream(localStream)");
  });
});

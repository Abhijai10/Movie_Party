import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  pairOfferer,
  parsePeerStats,
  startPeerMesh,
  type MeshSignal,
  type PeerMesh,
} from "./peerMesh";
import type { CallMode } from "./webrtc";

/**
 * A synthetic WebRTC network: real signalling routing (each mesh sends a
 * signal to one named member), fake peer connections that record exactly what
 * was applied to them. Nothing here touches a browser, a camera or a network.
 */

class FakeTrack {
  static nextId = 1;
  readonly id: string;
  readonly kind: "audio" | "video";
  enabled = true;
  readyState: "live" | "ended" = "live";
  stopCount = 0;

  constructor(kind: "audio" | "video") {
    this.kind = kind;
    this.id = `${kind}-${String(FakeTrack.nextId++)}`;
  }

  stop(): void {
    this.stopCount += 1;
    this.readyState = "ended";
  }

  applyConstraints(): Promise<void> {
    return Promise.resolve();
  }
}

class FakeStream {
  tracks: FakeTrack[] = [];

  addTrack(track: FakeTrack): void {
    if (!this.tracks.includes(track)) {
      this.tracks.push(track);
    }
  }

  removeTrack(track: FakeTrack): void {
    this.tracks = this.tracks.filter((candidate) => candidate !== track);
  }

  getTracks(): FakeTrack[] {
    return [...this.tracks];
  }

  getAudioTracks(): FakeTrack[] {
    return this.tracks.filter((track) => track.kind === "audio");
  }

  getVideoTracks(): FakeTrack[] {
    return this.tracks.filter((track) => track.kind === "video");
  }
}

class FakeSender {
  track: FakeTrack | null;
  parameters: { encodings: Array<{ maxBitrate?: number; scaleResolutionDownBy?: number }> } = {
    encodings: [{}],
  };

  constructor(track: FakeTrack) {
    this.track = track;
  }

  replaceTrack(track: FakeTrack | null): Promise<void> {
    this.track = track;
    return Promise.resolve();
  }

  getParameters(): typeof this.parameters {
    return structuredClone(this.parameters);
  }

  setParameters(parameters: typeof this.parameters): Promise<void> {
    this.parameters = parameters;
    return Promise.resolve();
  }
}

class FakePeerConnection {
  static instances: FakePeerConnection[] = [];
  static nextId = 1;

  readonly id: string;
  signalingState = "stable";
  connectionState = "new";
  localDescription: { type: string; sdp: string } | null = null;
  remoteDescription: { type: string; sdp: string } | null = null;
  appliedDescriptions: string[] = [];
  appliedCandidates: unknown[] = [];
  offers = 0;
  closed = false;
  senders: FakeSender[] = [];
  remoteSource: FakePeerConnection | null = null;
  stats: Record<string, unknown> = {};

  ontrack: ((event: { track: FakeTrack; streams: FakeStream[] }) => void) | null = null;
  onicecandidate: ((event: { candidate: unknown }) => void) | null = null;
  onconnectionstatechange: (() => void) | null = null;

  constructor() {
    this.id = `pc-${String(FakePeerConnection.nextId++)}`;
    FakePeerConnection.instances.push(this);
  }

  addTrack(track: FakeTrack): void {
    this.senders.push(new FakeSender(track));
  }

  getSenders(): FakeSender[] {
    return this.senders;
  }

  createOffer(): Promise<{ type: string; sdp: string }> {
    this.offers += 1;
    return Promise.resolve({ type: "offer", sdp: `offer:${this.id}:${String(this.offers)}` });
  }

  createAnswer(): Promise<{ type: string; sdp: string }> {
    return Promise.resolve({ type: "answer", sdp: `answer:${this.id}` });
  }

  setLocalDescription(description: { type: string; sdp?: string }): Promise<void> {
    this.appliedDescriptions.push(`local:${description.type}`);
    if (description.type === "rollback") {
      this.signalingState = "stable";
      return Promise.resolve();
    }
    this.localDescription = { type: description.type, sdp: description.sdp ?? "" };
    this.signalingState = description.type === "offer" ? "have-local-offer" : "stable";
    return this.maybeConnect();
  }

  setRemoteDescription(description: { type: string; sdp?: string }): Promise<void> {
    this.appliedDescriptions.push(`remote:${description.type}`);
    this.remoteDescription = { type: description.type, sdp: description.sdp ?? "" };
    this.signalingState = description.type === "offer" ? "have-remote-offer" : "stable";
    const sdp = description.sdp ?? "";
    const match = /(pc-\d+)/.exec(sdp);
    if (match) {
      this.remoteSource =
        FakePeerConnection.instances.find((pc) => pc.id === match[1] && pc !== this) ?? null;
    }
    return this.maybeConnect();
  }

  addIceCandidate(candidate: unknown): Promise<void> {
    this.appliedCandidates.push(candidate);
    return Promise.resolve();
  }

  getStats(): Promise<Record<string, unknown>> {
    return Promise.resolve(this.stats);
  }

  close(): void {
    this.closed = true;
    this.connectionState = "closed";
  }

  setConnectionState(state: string): void {
    this.connectionState = state;
    this.onconnectionstatechange?.();
  }

  private maybeConnect(): Promise<void> {
    if (!this.localDescription || !this.remoteDescription || this.remoteSource === null) {
      return Promise.resolve();
    }
    if (this.connectionState === "connected" || this.connectionState === "failed") {
      // A fresh offer on a failed pair does not reconnect it by itself; ICE has
      // to succeed first, which this fake only reports through setConnectionState.
      return Promise.resolve();
    }
    this.connectionState = "connected";
    const remote = new FakeStream();
    for (const sender of this.remoteSource.senders) {
      if (sender.track) {
        remote.addTrack(sender.track);
      }
    }
    for (const track of remote.getTracks()) {
      this.ontrack?.({ track, streams: [remote] });
    }
    this.onconnectionstatechange?.();
    return Promise.resolve();
  }
}

const createConnection = vi.fn(() => new FakePeerConnection() as unknown as RTCPeerConnection);
const acquireMedia = vi.fn();
const stopStream = vi.fn();

vi.mock("./webrtc", async (importOriginal) => {
  const actual = await importOriginal<typeof import("./webrtc")>();
  return {
    ...actual,
    acquireRealCallMedia: (...args: unknown[]) => {
      const result: unknown = acquireMedia(...args);
      return result as Awaited<ReturnType<typeof actual.acquireRealCallMedia>>;
    },
    createMoviePartyPeerConnection: () => createConnection(),
    stopCallStream: (stream: MediaStream) => {
      stopStream(stream);
      actual.stopCallStream(stream);
    },
  };
});

function localStream(kind: "audio" | "video" | "both"): FakeStream {
  const stream = new FakeStream();
  if (kind !== "video") {
    stream.addTrack(new FakeTrack("audio"));
  }
  if (kind !== "audio") {
    stream.addTrack(new FakeTrack("video"));
  }
  return stream;
}

type Member = { id: string; role: "HOST" | "GUEST" };
type Call = { meshes: Map<string, PeerMesh>; signals: Array<[string, string, MeshSignal]> };

let clock = 1;

async function settle(): Promise<void> {
  for (let i = 0; i < 16; i += 1) {
    await Promise.resolve();
  }
}

/**
 * Start a call between every member. Signals are delivered to the target's
 * mesh exactly as the Rust relay would (one named recipient), and any signal
 * produced before its recipient existed is delivered once it does.
 */
async function startCall(
  members: Member[],
  mode: CallMode = "VIDEO_VOICE",
): Promise<Call> {
  const meshes = new Map<string, PeerMesh>();
  const pending: Array<[string, string, MeshSignal]> = [];
  const signals: Array<[string, string, MeshSignal]> = [];
  const deliver = (to: string, from: string, signal: MeshSignal) => {
    signals.push([from, to, signal]);
    const target = meshes.get(to);
    if (!target) {
      pending.push([from, to, signal]);
      return;
    }
    target.applySignal({ ...signal, fromDeviceId: from, createdHostTimeUs: clock++ });
  };
  for (const member of members) {
    const mesh = await startPeerMesh({
      selfId: member.id,
      role: member.role,
      mode,
      cameraEnabled: true,
      microphoneEnabled: true,
      onSignal: (to, signal) => { deliver(to, member.id, signal); },
    });
    meshes.set(member.id, mesh);
    for (let index = pending.length - 1; index >= 0; index -= 1) {
      const entry = pending[index];
      if (!entry) {
        continue;
      }
      const [from, to, signal] = entry;
      if (to !== member.id) {
        continue;
      }
      pending.splice(index, 1);
      mesh.applySignal({ ...signal, fromDeviceId: from, createdHostTimeUs: clock++ });
    }
  }
  // ADR-0008 star: the host's roster names every guest; a guest's roster names
  // its host only, so a guest never opens a peer connection it cannot address.
  const host = members.find((member) => member.role === "HOST");
  for (const member of members) {
    const roster =
      member.role === "HOST"
        ? members.map((entry) => ({ deviceId: entry.id, role: entry.role }))
        : [
            { deviceId: member.id, role: member.role },
            ...(host ? [{ deviceId: host.id, role: host.role }] : []),
          ];
    meshes.get(member.id)?.reconcile(roster);
  }
  await settle();
  return { meshes, signals };
}

function connectionCount(): number {
  return FakePeerConnection.instances.length;
}

function required<T>(value: T | undefined | null, what: string): T {
  if (value === undefined || value === null) {
    throw new Error(`missing ${what}`);
  }
  return value;
}

describe("M19C group call mesh", () => {
  beforeEach(() => {
    FakePeerConnection.instances = [];
    FakePeerConnection.nextId = 1;
    FakeTrack.nextId = 1;
    createConnection.mockClear();
    acquireMedia.mockReset();
    stopStream.mockClear();
    clock = 1;
    vi.stubGlobal("MediaStream", FakeStream);
    acquireMedia.mockImplementation(() =>
      Promise.resolve({
        stream: localStream("both") as unknown as MediaStream,
        usedRealMedia: true,
        errorCode: null,
        deviceFallback: false,
      }),
    );
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("opens one connection per member and captures the camera once", async () => {
    const mesh = await startPeerMesh({
      selfId: "device-host",
      role: "HOST",
      mode: "VIDEO_VOICE",
      cameraEnabled: true,
      microphoneEnabled: true,
      onSignal: () => undefined,
    });
    mesh.reconcile([
      { deviceId: "device-a", role: "GUEST" },
      { deviceId: "device-b", role: "GUEST" },
      { deviceId: "device-c", role: "GUEST" },
    ]);
    await settle();

    expect(acquireMedia).toHaveBeenCalledTimes(1);
    expect(mesh.peers()).toHaveLength(3);
    expect(createConnection).toHaveBeenCalledTimes(3);
    // The same local track object is on every connection.
    const pcs = FakePeerConnection.instances;
    const trackIds = pcs.map((pc) => pc.senders[0]?.track?.id);
    expect(new Set(trackIds).size).toBe(1);
  });

  it("keeps the two-person call working: host offers, guest answers", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const host = call.meshes.get("device-host");
    const guest = call.meshes.get("device-a");
    const hostPeer = host?.peers()[0];
    const guestPeer = guest?.peers()[0];
    expect(host?.peers()).toHaveLength(1);
    expect(guest?.peers()).toHaveLength(1);
    expect(hostPeer?.state).toBe("connected");
    expect(guestPeer?.state).toBe("connected");
    expect(hostPeer?.stream.getTracks()).toHaveLength(2);
    expect(guestPeer?.stream.getTracks()).toHaveLength(2);
    expect(hostPeer?.offerer).toBe(true);
    expect(guestPeer?.offerer).toBe(false);
  });

  it("routes each member's answer to its own connection and no other", async () => {
    await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
      { id: "device-b", role: "GUEST" },
    ]);
    const hostConnections = FakePeerConnection.instances.filter((pc) =>
      pc.appliedDescriptions.includes("local:offer"),
    );
    expect(hostConnections).toHaveLength(2);

    const answers = hostConnections.map((pc) =>
      pc.appliedDescriptions.filter((entry) => entry === "remote:answer").length,
    );
    expect(answers).toEqual([1, 1]);
    // Each host connection heard from exactly one guest: the answers name
    // different peer connections, so no SDP was shared between pairs.
    const remoteSources = hostConnections.map((pc) => pc.remoteSource?.id);
    expect(remoteSources[0]).toBeTruthy();
    expect(remoteSources[1]).toBeTruthy();
    expect(remoteSources[0]).not.toEqual(remoteSources[1]);
  });

  it("gives every member a distinct remote stream per pair", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
      { id: "device-b", role: "GUEST" },
    ]);
    const host = call.meshes.get("device-host");
    const guestA = call.meshes.get("device-a");
    expect(host?.peers().map((peer) => peer.state)).toEqual(["connected", "connected"]);
    expect(new Set(host?.peers().map((peer) => peer.stream)).size).toBe(2);
    expect(guestA?.peers()).toHaveLength(1);
    const streamIds = host?.peers().flatMap((peer) =>
      peer.stream.getTracks().map((track) => track.id),
    );
    expect(new Set(streamIds).size).toBe(4);
  });

  it("applies a duplicate offer once", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const guest = call.meshes.get("device-a");
    const offer = call.signals.find(
      ([from, , signal]) => from === "device-host" && signal.signalType === "OFFER",
    );
    expect(offer).toBeTruthy();
    const [, to, signal] = required(offer, "host offer");
    guest?.applySignal({ ...signal, fromDeviceId: "device-host", createdHostTimeUs: clock++ });
    guest?.applySignal({ ...signal, fromDeviceId: "device-host", createdHostTimeUs: clock++ });
    await settle();
    const guestPc = FakePeerConnection.instances.find(
      (pc) => pc.appliedDescriptions.includes("local:answer"),
    );
    expect(
      guestPc?.appliedDescriptions.filter((entry) => entry === "remote:offer").length,
    ).toBe(1);
    expect(to).toBe("device-a");
  });

  it("ignores a signal from a member that is not seated", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const before = connectionCount();
    call.meshes.get("device-a")?.applySignal({
      signalType: "OFFER",
      data: JSON.stringify({ type: "offer", sdp: "from a removed member" }),
      fromDeviceId: "device-gone",
      createdHostTimeUs: clock++,
    });
    await settle();
    expect(connectionCount()).toBe(before);
  });

  it("reports one failed pair without taking the other down", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
      { id: "device-b", role: "GUEST" },
    ]);
    const host = call.meshes.get("device-host");
    const hostConnections = FakePeerConnection.instances.filter((pc) =>
      pc.appliedDescriptions.includes("local:offer"),
    );
    const firstPair = required(hostConnections[0], "first host pair");
    firstPair.setConnectionState("failed");
    await settle();
    // The pair's offerer spends exactly one ICE restart on the failure; the
    // pair stays "reconnecting" while that is in flight.
    expect(host?.peers().filter((peer) => peer.state === "reconnecting")).toHaveLength(1);
    firstPair.setConnectionState("failed");
    await settle();
    const failed = host?.peers().find((peer) => peer.state === "failed");
    expect(failed?.errorCode).toBe("MP-CALL-013");
    expect(host?.peers().filter((peer) => peer.state === "connected")).toHaveLength(1);
  });

  it("closes only the removed member's connection", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
      { id: "device-b", role: "GUEST" },
    ]);
    const host = call.meshes.get("device-host");
    host?.reconcile([
      { deviceId: "device-host", role: "HOST" },
      { deviceId: "device-b", role: "GUEST" },
    ]);
    await settle();
    expect(host?.peers()).toHaveLength(1);
    expect(stopStream).not.toHaveBeenCalled();
    expect(
      host?.localStream.getTracks().every((track) => track.readyState === "live"),
    ).toBe(true);
  });

  it("leaving closes every connection and releases capture once", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
      { id: "device-b", role: "GUEST" },
    ]);
    const host = call.meshes.get("device-host");
    const hostConnections = FakePeerConnection.instances.filter((pc) =>
      pc.appliedDescriptions.includes("local:offer"),
    );
    const tracks = [
      ...(required(host, "host mesh").localStream.getTracks() as unknown as FakeTrack[]),
    ];
    host?.close();
    expect(hostConnections.every((pc) => pc.closed)).toBe(true);
    expect(stopStream).toHaveBeenCalledTimes(1);
    expect(tracks.every((track) => track.stopCount === 1)).toBe(true);
  });

  it("mute and camera-off reach every connection without renegotiating", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
      { id: "device-b", role: "GUEST" },
    ]);
    const host = call.meshes.get("device-host");
    host?.setMicrophoneEnabled(false);
    host?.setCameraEnabled(false);
    const hostConnections = FakePeerConnection.instances.filter((pc) =>
      pc.appliedDescriptions.includes("local:offer"),
    );
    for (const pc of hostConnections) {
      const audio = pc.senders.find((sender) => sender.track?.kind === "audio");
      const video = pc.senders.find((sender) => sender.track?.kind === "video");
      expect(audio?.track?.enabled).toBe(false);
      expect(video?.track?.enabled).toBe(false);
    }
  });

  it("renegotiates one pair when its peer restarts", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
      { id: "device-b", role: "GUEST" },
    ]);
    const hostConnections = FakePeerConnection.instances.filter((pc) =>
      pc.appliedDescriptions.includes("local:offer"),
    );
    const firstPair = required(hostConnections[0], "first host pair");
    const secondPair = required(hostConnections[1], "second host pair");
    const offersBefore = firstPair.offers;
    const signalsBefore = call.signals.length;
    // Guest B restarted its session and pokes; only B's pair re-offers.
    call.meshes.get("device-host")?.applySignal({
      signalType: "RENEGOTIATE",
      data: JSON.stringify({ marker: "restart", generation: 1 }),
      fromDeviceId: "device-b",
      createdHostTimeUs: clock++,
    });
    await settle();
    expect(secondPair.offers).toBe(offersBefore + 1);
    expect(firstPair.offers).toBe(offersBefore);
    const fresh = call.signals.slice(signalsBefore);
    expect(fresh.filter(([, , signal]) => signal.signalType === "OFFER")).toHaveLength(1);
  });

  it("reads per-pair bandwidth and encoder cost from stats", async () => {
    const mesh = await startPeerMesh({
      selfId: "device-host",
      role: "HOST",
      mode: "VIDEO_VOICE",
      cameraEnabled: true,
      microphoneEnabled: true,
      onSignal: () => undefined,
    });
    mesh.reconcile([{ deviceId: "device-a", role: "GUEST" }]);
    await settle();
    const pc = required(FakePeerConnection.instances[0], "first peer connection");
    const now = vi.spyOn(performance, "now");
    now.mockReturnValue(1_000);
    pc.stats = {
      out: { type: "outbound-rtp", bytesSent: 100_000, totalEncodeTime: 0.4 },
      in: { type: "inbound-rtp", bytesReceived: 50_000, packetsLost: 2 },
    };
    await mesh.sampleStats();
    now.mockReturnValue(3_000);
    pc.stats = {
      out: { type: "outbound-rtp", bytesSent: 200_000, totalEncodeTime: 0.9 },
      in: { type: "inbound-rtp", bytesReceived: 70_000, packetsLost: 3 },
    };
    await mesh.sampleStats();
    const stats = mesh.peer("device-a")?.stats;
    expect(stats?.outboundKbps).toBe(400);
    expect(stats?.inboundKbps).toBe(80);
    // 0.5 s of encode across a 2 s window is a quarter of one core.
    expect(stats?.encodeUtilization).toBeCloseTo(0.25);
    expect(stats?.packetsLost).toBe(3);
  });
});

describe("pair offerer rule", () => {
  it("keeps the host as the offerer and breaks guest ties by device id", () => {
    expect(pairOfferer({ deviceId: "z", role: "HOST" }, { deviceId: "a", role: "GUEST" })).toBe(
      true,
    );
    expect(pairOfferer({ deviceId: "a", role: "GUEST" }, { deviceId: "z", role: "HOST" })).toBe(
      false,
    );
    expect(pairOfferer({ deviceId: "a", role: "GUEST" }, { deviceId: "b", role: "GUEST" })).toBe(
      true,
    );
    expect(pairOfferer({ deviceId: "b", role: "GUEST" }, { deviceId: "a", role: "GUEST" })).toBe(
      false,
    );
  });
});

describe("parsePeerStats", () => {
  it("reports no rate on the first sample rather than inventing one", () => {
    const stats = parsePeerStats(
      { out: { type: "outbound-rtp", bytesSent: 900_000 } },
      null,
      0,
    );
    expect(stats.outboundKbps).toBe(0);
    expect(stats.inboundKbps).toBe(0);
  });

  it("derives rates from the byte delta over the window", () => {
    const stats = parsePeerStats(
      {
        out: { type: "outbound-rtp", bytesSent: 200_000, totalEncodeTime: 2 },
        pair: { type: "candidate-pair", currentRoundTripTime: 0.042 },
      },
      { bytesSent: 100_000, bytesReceived: 0, encodeSeconds: 1 },
      2_000,
    );
    expect(stats.outboundKbps).toBe(400);
    expect(stats.encodeUtilization).toBeCloseTo(0.5);
    expect(stats.roundTripTimeMs).toBe(42);
  });
});

describe("M19C follow-up: a voice-only gate never opens a group camera", () => {
  beforeEach(() => {
    FakePeerConnection.instances = [];
    FakePeerConnection.nextId = 1;
    FakeTrack.nextId = 1;
    acquireMedia.mockReset();
    clock = 1;
    vi.stubGlobal("MediaStream", FakeStream);
    // What the real acquisition does: both kinds are captured even when the
    // camera starts disabled, and the initial state is applied to the tracks.
    acquireMedia.mockImplementation(
      (_mode: string, cameraEnabled: boolean, microphoneEnabled: boolean) => {
        const stream = localStream("both");
        for (const track of stream.getVideoTracks()) {
          track.enabled = cameraEnabled;
        }
        for (const track of stream.getAudioTracks()) {
          track.enabled = microphoneEnabled;
        }
        return Promise.resolve({
          stream: stream as unknown as MediaStream,
          usedRealMedia: true,
          errorCode: null,
          deviceFallback: false,
        });
      },
    );
  });

  afterEach(() => {
    vi.unstubAllGlobals();
    vi.clearAllMocks();
  });

  it("keeps voice on every pair and the camera shut until capacity permits it", async () => {
    const mesh = await startPeerMesh({
      selfId: "device-host",
      role: "HOST",
      mode: "VIDEO_VOICE",
      cameraEnabled: false,
      microphoneEnabled: true,
      onSignal: () => undefined,
    });
    mesh.reconcile([
      { deviceId: "device-a", role: "GUEST" },
      { deviceId: "device-b", role: "GUEST" },
    ]);
    await settle();

    const firstCall = acquireMedia.mock.calls[0] as unknown[] | undefined;
    expect(acquireMedia).toHaveBeenCalledTimes(1);
    expect(firstCall?.[1]).toBe(false);
    // The microphone is never part of the camera gate.
    expect(firstCall?.[2]).toBe(true);
    for (const pc of FakePeerConnection.instances) {
      const audio = pc.senders.filter((sender) => sender.track?.kind === "audio");
      const video = pc.senders.filter((sender) => sender.track?.kind === "video");
      expect(audio).toHaveLength(1);
      expect(audio[0]?.track?.enabled).toBe(true);
      expect(video.length).toBeGreaterThan(0);
      expect(video.every((sender) => sender.track?.enabled === false)).toBe(true);
    }

    // Capacity arrives and permits video: the captured track turns on, and no
    // second acquisition (and no renegotiation) is needed.
    mesh.setLocalTracksEnabled(true, true);
    await settle();
    expect(acquireMedia).toHaveBeenCalledTimes(1);
    for (const pc of FakePeerConnection.instances) {
      const video = pc.senders.filter((sender) => sender.track?.kind === "video");
      expect(video.every((sender) => sender.track?.enabled === true)).toBe(true);
    }
  });
});

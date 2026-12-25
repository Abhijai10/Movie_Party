import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  pairOfferer,
  parsePeerStats,
  startPeerMesh,
  type MeshSignal,
  type PeerMesh,
} from "./peerMesh";
import type { CallMode } from "./webrtc";
import type { CameraTierState } from "./callSession";
import { DEFAULT_CALL_DEVICE_PREFERENCES } from "./mediaDevices";
import { receivesLiveTrack } from "../overlays/callTileState";

/**
 * A synthetic WebRTC network: real signalling routing (each mesh sends a
 * signal to one named member), fake peer connections that record exactly what
 * was applied to them. Nothing here touches a browser, a camera or a network.
 */

class FakeTrack extends EventTarget {
  static nextId = 1;
  readonly id: string;
  readonly kind: "audio" | "video";
  enabled = true;
  readyState: "live" | "ended" = "live";
  stopCount = 0;
  muted = false;

  constructor(kind: "audio" | "video") {
    super();
    this.kind = kind;
    this.id = `${kind}-${String(FakeTrack.nextId++)}`;
  }

  setMuted(muted: boolean): void {
    this.muted = muted;
    this.dispatchEvent(new Event(muted ? "mute" : "unmute"));
  }

  /** M27B: simulate the platform withdrawing the device (permission revoked). */
  endExternally(): void {
    this.readyState = "ended";
    this.dispatchEvent(new Event("ended"));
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
  /** M27B: injected to prove a failed replacement surfaces, never swallows. */
  replaceTrackFailure: Error | null = null;
  replaceTrackCalls: Array<FakeTrack | null> = [];

  constructor(track: FakeTrack | null) {
    this.track = track;
  }

  replaceTrack(track: FakeTrack | null): Promise<void> {
    this.replaceTrackCalls.push(track);
    if (this.replaceTrackFailure) {
      return Promise.reject(this.replaceTrackFailure);
    }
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

  addTrack(track: FakeTrack): FakeSender {
    const sender = new FakeSender(track);
    this.senders.push(sender);
    return sender;
  }

  addTransceiver(track: FakeTrack | string): { sender: FakeSender } {
    const sender = new FakeSender(typeof track === "string" ? null : track);
    this.senders.push(sender);
    return { sender };
  }

  getSenders(): FakeSender[] {
    return this.senders;
  }

  nextOffer(): { type: string; sdp: string } {
    this.offers += 1;
    return { type: "offer", sdp: `offer:${this.id}:${String(this.offers)}` };
  }

  createOffer(): Promise<{ type: string; sdp: string }> {
    return Promise.resolve(this.nextOffer());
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
    // Faithful ordering: a browser rejects candidates before its remote
    // description exists, so the mesh must hold them until the SDP lands.
    if (this.closed) {
      return Promise.reject(new Error("InvalidStateError: connection closed"));
    }
    if (this.remoteDescription === null) {
      return Promise.reject(
        new Error("InvalidStateError: remote description is not set"),
      );
    }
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

  it("M36C Privacy rejoin replaces only the authenticated peer's previous physical RTC connection", async () => {
    const seats = [
      { deviceId: "host", role: "HOST" },
      { deviceId: "guest", role: "GUEST" },
    ] as const;
    const owners = new Map<string, PeerMesh>();
    const sent: { from: string; to: string; s: MeshSignal }[] = [];
    const offers: number[] = [];
    async function open(id: "host" | "guest") {
      const mesh = await startPeerMesh({
        selfId: id,
        role: id === "host" ? "HOST" : "GUEST",
        roomIdentity: "private-room",
        explicitDevices: true,
        mode: "VIDEO_VOICE",
        microphoneEnabled: false,
        cameraEnabled: false,
        onSignal(to, s) {
          if (s.signalType === "OFFER")
            offers.push(
              (JSON.parse(s.data) as { __mp: { generation: number } }).__mp
                .generation,
            );
          sent.push({ from: id, to, s });
        },
      });
      owners.set(id, mesh);
      mesh.reconcile([...seats]);
      return mesh;
    }
    async function pump() {
      for (let i = 0; i < 20; i++) {
        await settle();
        for (const { from, to, s } of sent.splice(0)) {
          owners
            .get(to)
            ?.applySignal({
              ...s,
              fromDeviceId: from,
              createdHostTimeUs: clock++,
            });
        }
      }
    }
    const host = await open("host");
    const originalGuest = await open("guest");
    try {
      await pump();
      const firstHost = required(FakePeerConnection.instances[0], "host leg");
      expect(host.peer("guest")?.state).toBe("connected");
      originalGuest.close();
      await open("guest");
      await pump();
      expect(firstHost.closed).toBe(true);
      expect(offers).toEqual([0, 0]); // a fresh pair never needs a simultaneous ICE restart
      expect(FakePeerConnection.instances).toHaveLength(4);
      expect(
        FakePeerConnection.instances.filter((pc) => !pc.closed),
      ).toHaveLength(2);
      expect(host.peer("guest")?.state).toBe("connected");
      expect(owners.get("guest")?.peer("host")?.state).toBe("connected");
      expect(acquireMedia).not.toHaveBeenCalled();
    } finally {
      for (const mesh of owners.values()) mesh.close();
    }
  });

  it("M41F three-seat star repeats three receive-only Privacy replacements on host and guest", async()=>{
    type Seat="host"|"guest"|"third";
    const owners=new Map<Seat,PeerMesh>(),sent:Array<{from:Seat;to:Seat;s:MeshSignal}>=[],archive:Array<{from:Seat;to:Seat;s:MeshSignal}>=[];
    const series: Array<{stage:string;live:number;total:number;host:number;guest:number;third:number}>=[];
    let third=false;
    const roster=(id:Seat)=>id==="host"?[
      {deviceId:"guest",role:"GUEST" as const},...(third?[{deviceId:"third",role:"GUEST" as const}]:[])
    ]:[{deviceId:"host",role:"HOST" as const}];
    const open=async(id:Seat)=>{
      const mesh=await startPeerMesh({selfId:id,role:id==="host"?"HOST":"GUEST",roomIdentity:"owned-f41f",
        mode:"VIDEO_VOICE",cameraEnabled:false,microphoneEnabled:false,explicitDevices:true,
        onSignal(to,s){const e={from:id,to:to as Seat,s};sent.push(e);archive.push(e);}});
      owners.set(id,mesh);mesh.reconcile(roster(id));return mesh;
    };
    const pump=async()=>{
      for(let i=0;i<20;i++){await settle();for(const e of sent.splice(0))owners.get(e.to)?.applySignal({...e.s,fromDeviceId:e.from,createdHostTimeUs:clock++});}
    };
    const evidence=(stage:string)=>{
      const row={stage,live:FakePeerConnection.instances.filter(pc=>!pc.closed).length,total:connectionCount(),
        host:owners.get("host")?.peers().length??0,guest:owners.get("guest")?.peers().length??0,third:owners.get("third")?.peers().length??0};
      series.push(row);
      expect(row.live).toBe(third?4:2);expect(row.host).toBe(third?2:1);expect(row.guest).toBe(1);expect(row.third).toBe(third?1:0);
      for(const mesh of owners.values()){expect(mesh.localStream.getTracks()).toHaveLength(0);expect(mesh.peers().every(peer=>peer.state==="connected")).toBe(true);}
    };
    try{
      let host=await open("host");await open("guest");await pump();evidence("two");
      third=true;const oldGuestStream=host.peer("guest")?.stream;host.reconcile(roster("host"));await open("third");await pump();
      expect(host.peer("guest")?.stream).toBe(oldGuestStream);evidence("late third");
      for(const role of ["guest","host"] as const){
        for(let cycle=0;cycle<3;cycle++){
          const before=archive.slice(-8),otherStream=host.peer("third")?.stream;
          required(owners.get(role),"current owner").close();const fresh=await open(role);if(role==="host")host=fresh;
          await pump();evidence(role+" replacement "+String(cycle+1));
          if(role==="guest")expect(host.peer("third")?.stream).toBe(otherStream);
          const total=connectionCount();
          for(const e of before)owners.get(e.to)?.applySignal({...e.s,fromDeviceId:e.from,createdHostTimeUs:clock++});
          await pump();expect(connectionCount()).toBe(total);evidence(role+" retired replay "+String(cycle+1));
        }
      }
      expect(acquireMedia).not.toHaveBeenCalled();
      console.log("M41F synthetic per-pair lifetime series",JSON.stringify(series));
    }finally{for(const mesh of owners.values())mesh.close();}
    expect(FakePeerConnection.instances.every(pc=>pc.closed)).toBe(true);
  });

  it("M36C overlapping offer, opposing offer and renegotiation publish only the current exchange", async () => {
    const outbound: MeshSignal[] = [];
    let unblock: (() => void) | undefined;
    const first = vi
      .spyOn(FakePeerConnection.prototype, "createOffer")
      .mockImplementationOnce(async function (this: FakePeerConnection) {
        const ephemeral = this.nextOffer();
        await new Promise<void>((resolve) => {
          unblock = resolve;
        });
        return ephemeral;
      });
    const host = await startPeerMesh({
      selfId: "host",
      role: "HOST",
      mode: "VIDEO_VOICE",
      microphoneEnabled: false,
      cameraEnabled: false,
      onSignal: (_, s) => outbound.push(s),
    });
    try {
      host.reconcile([{ deviceId: "guest", role: "GUEST" }]);
      await settle();
      const pc = required(FakePeerConnection.instances[0], "active offerer");
      const release = required(unblock, "initial createOffer in flight");
      const inject = (type: MeshSignal["signalType"], data: object) => {
        host.applySignal({
          fromDeviceId: "guest",
          createdHostTimeUs: clock++,
          signalType: type,
          data: JSON.stringify(data),
        });
      };
      // Same event-loop turn, while the first offer's platform promise is held.
      // First poke invalidates the old generation; a fresh competing offer
      // from the legitimate peer must not displace the elected room host.
      inject("RENEGOTIATE", {
        marker: "guest-restart",
        generation: 1,
        session: "guest-session",
      });
      inject("OFFER", {
        type: "offer",
        sdp: "competing-guest-offer",
        __mp: { session: "guest-session", generation: 1 },
      });
      expect(outbound.filter((s) => s.signalType === "OFFER")).toHaveLength(0);
      release();
      await settle();
      await settle();
      const sends = outbound.filter((s) => s.signalType === "OFFER");
      expect(sends).toHaveLength(1);
      expect(
        JSON.parse(required(sends[0], "current offer").data),
      ).toMatchObject({
        sdp: `offer:${pc.id}:2`,
        __mp: { generation: 1 },
      });
      expect(pc.appliedDescriptions).toEqual(["local:offer"]);
      inject("ANSWER", {
        type: "answer",
        sdp: "answer:guest-current",
        __mp: { session: "guest-session", generation: 1 },
      });
      await settle();
      expect(pc.signalingState).toBe("stable");
      expect(pc.appliedDescriptions).toEqual(["local:offer", "remote:answer"]);
      expect(host.peer("guest")?.errorCode).toBeNull();
      expect(connectionCount()).toBe(1);
    } finally {
      host.close();
      first.mockRestore();
    }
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

describe("M27B — capture ownership, sender identity and signaling hygiene", () => {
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

  function deferred<T>() {
    let resolve!: (value: T) => void;
    const promise = new Promise<T>((never) => {
      resolve = never;
    });
    return { promise, resolve };
  }

  const tier = (enabled: boolean): CameraTierState => ({
    enabled,
    tier: "B",
    width: 1280,
    height: 720,
    fps: 30,
    targetBitrateBps: 2_500_000,
  });

  const acquisition = (stream: FakeStream) => ({
    stream: stream as unknown as MediaStream,
    usedRealMedia: true,
    errorCode: null,
    deviceFallback: false,
  });

  it("M33B listen-only starts without hardware; voice and camera attach to pre-negotiated lanes", async () => {
    const signals: MeshSignal[] = [];
    const mesh = await startPeerMesh({
      selfId: "device-host", role: "HOST", mode: "VIDEO_VOICE",
      cameraEnabled: false, microphoneEnabled: false, explicitDevices: true,
      onSignal: (_peer, signal) => signals.push(signal),
    });
    mesh.reconcile([{ deviceId: "guest", role: "GUEST" }, { deviceId: "guest2", role: "GUEST" }]);
    await settle();
    expect(acquireMedia).not.toHaveBeenCalled();
    const links = [...FakePeerConnection.instances];
    expect(links).toHaveLength(2);
    expect(links.every((link) => link.senders.length === 2 && link.senders.every((sender) => sender.track === null))).toBe(true);
    const offers = signals.filter((signal) => signal.signalType === "OFFER").length;
    const voice = localStream("audio");
    acquireMedia.mockImplementationOnce(() => Promise.resolve(acquisition(voice)));
    mesh.setLocalTracksEnabled(false, true);
    await settle();
    expect(acquireMedia.mock.calls[0]?.slice(1, 3)).toEqual([false, true]);
    expect(links.every((link) => link.senders[0]?.track === voice.getAudioTracks()[0])).toBe(true);
    const camera = localStream("video");
    acquireMedia.mockImplementationOnce(() => Promise.resolve(acquisition(camera)));
    mesh.setLocalTracksEnabled(true, true);
    await settle();
    expect(acquireMedia.mock.calls[1]?.slice(1, 3)).toEqual([true, false]);
    expect(links.every((link) => link.senders[1]?.track === camera.getVideoTracks()[0])).toBe(true);
    expect(signals.filter((signal) => signal.signalType === "OFFER")).toHaveLength(offers);
    mesh.reconcile([{ deviceId: "guest2", role: "GUEST" }]);
    expect(links[0]?.closed).toBe(true);
    expect(links[1]?.closed).toBe(false);
    expect(voice.getAudioTracks()[0]?.stopCount).toBe(0);
    mesh.close();
    expect(links[1]?.closed).toBe(true);
    expect(voice.getAudioTracks()[0]?.stopCount).toBe(1);
    expect(camera.getVideoTracks()[0]?.stopCount).toBe(1);
  });

  it("M33B late microphone permission after entering Privacy is discarded; exit does not reacquire", async () => {
    const controller = new AbortController();
    const opts = {
      selfId: "host", role: "HOST" as const, mode: "VIDEO_VOICE" as const,
      cameraEnabled: false, microphoneEnabled: false, explicitDevices: true,
      signal: controller.signal, onSignal: () => undefined,
    };
    const mesh = await startPeerMesh(opts);
    mesh.reconcile([{ deviceId: "guest", role: "GUEST" }]);
    const late = localStream("audio");
    const result = deferred<ReturnType<typeof acquisition>>();
    acquireMedia.mockImplementationOnce(() => result.promise);
    mesh.setLocalTracksEnabled(false, true);
    expect(acquireMedia).toHaveBeenCalledTimes(1);
    controller.abort();
    mesh.close();
    result.resolve(acquisition(late));
    await settle();
    expect(late.getAudioTracks()[0]?.stopCount).toBe(1);
    expect(mesh.localStream.getTracks()).toHaveLength(0);

    const after = await startPeerMesh({ ...opts, signal: undefined });
    after.reconcile([{ deviceId: "guest", role: "GUEST" }]);
    await settle();
    expect(acquireMedia).toHaveBeenCalledTimes(1);
    expect(after.localStream.getTracks()).toHaveLength(0);
    after.close();
  });

  it("M33B late camera and microphone are stopped; after Privacy only the explicit device can send", async () => {
    const controller = new AbortController();
    const opts = {
      selfId: "host", role: "HOST" as const, mode: "VIDEO_VOICE" as const,
      cameraEnabled: false, microphoneEnabled: false, explicitDevices: true,
      onSignal: () => undefined,
    };
    const mesh = await startPeerMesh({ ...opts, signal: controller.signal });
    mesh.reconcile([{ deviceId: "guest", role: "GUEST" }]);
    const waiting = deferred<ReturnType<typeof acquisition>>();
    const held = localStream("both");
    acquireMedia.mockImplementationOnce(() => waiting.promise);
    mesh.setLocalTracksEnabled(true, true);
    expect(acquireMedia.mock.calls[0]?.slice(1, 3)).toEqual([true, true]);
    controller.abort();
    mesh.close();
    await mesh.setPreferences(DEFAULT_CALL_DEVICE_PREFERENCES);
    waiting.resolve(acquisition(held));
    await settle();
    expect(held.getTracks().map((track) => track.stopCount)).toEqual([1, 1]);
    expect(mesh.localStream.getTracks()).toHaveLength(0);
    expect(FakePeerConnection.instances[0]?.closed).toBe(true);

    const listener = await startPeerMesh(opts);
    listener.reconcile([{ deviceId: "guest", role: "GUEST" }]);
    await listener.setPreferences(DEFAULT_CALL_DEVICE_PREFERENCES);
    expect(acquireMedia).toHaveBeenCalledTimes(1);
    const voice = localStream("audio");
    acquireMedia.mockImplementationOnce(() => Promise.resolve(acquisition(voice)));
    listener.setLocalTracksEnabled(false, true);
    await settle();
    expect(acquireMedia.mock.calls[1]?.slice(1, 3)).toEqual([false, true]);
    expect(FakePeerConnection.instances.at(-1)?.senders.map((sender) => sender.track))
      .toEqual([voice.getAudioTracks()[0], null]);
    listener.close();
  });

  it("M33B updates existing call surfaces as the same receiver track mutes and resumes", async () => {
    const changed = vi.fn();
    const mesh = await startPeerMesh({
      selfId: "guest", role: "GUEST", mode: "VIDEO_VOICE", explicitDevices: true,
      cameraEnabled: false, microphoneEnabled: false, onSignal: () => undefined,
      onPeersChange: changed,
    });
    mesh.reconcile([{ deviceId: "host", role: "HOST" }]);
    const connection = required(FakePeerConnection.instances[0], "connection");
    const camera = new FakeTrack("video");
    camera.muted = true;
    connection.ontrack?.({ track: camera, streams: [] });
    const stream = required(mesh.peer("host"), "peer").stream;
    expect(receivesLiveTrack(stream, "video")).toBe(false);
    changed.mockClear();
    camera.setMuted(false);
    expect(changed).toHaveBeenCalledTimes(1);
    expect(receivesLiveTrack(stream, "video")).toBe(true);
    expect(mesh.peer("host")?.stream).toBe(stream);
    camera.setMuted(true);
    expect(receivesLiveTrack(stream, "video")).toBe(false);
    camera.endExternally();
    expect(stream.getTracks()).toHaveLength(0);
    mesh.close();
    changed.mockClear();
    camera.setMuted(false);
    expect(changed).not.toHaveBeenCalled();
  });

  it("M33B a device selection overtakes a pending acquisition and permission withdrawal blocks refresh", async () => {
    const ended = vi.fn();
    const mesh = await startPeerMesh({
      selfId: "host", role: "HOST", mode: "VIDEO_VOICE",
      cameraEnabled: false, microphoneEnabled: false, explicitDevices: true,
      onDeviceEnded: ended, onSignal: () => undefined,
    });
    mesh.reconcile([{ deviceId: "guest", role: "GUEST" }]);
    const old = deferred<ReturnType<typeof acquisition>>();
    const earlier = localStream("audio");
    const preferred = localStream("audio");
    acquireMedia.mockImplementationOnce(() => old.promise)
      .mockImplementationOnce(() => Promise.resolve(acquisition(preferred)));
    mesh.setLocalTracksEnabled(false, true);
    await mesh.setPreferences({ ...DEFAULT_CALL_DEVICE_PREFERENCES, microphoneId: "preferred-mic" });
    old.resolve(acquisition(earlier));
    await settle();
    expect(earlier.getAudioTracks()[0]?.stopCount).toBe(1);
    expect(mesh.localStream.getAudioTracks()[0]).toBe(preferred.getAudioTracks()[0]);
    preferred.getAudioTracks()[0]?.endExternally();
    await settle();
    await mesh.setPreferences(DEFAULT_CALL_DEVICE_PREFERENCES);
    expect(ended).toHaveBeenCalledExactlyOnceWith("audio");
    expect(mesh.localStream.getTracks()).toHaveLength(0);
    expect(acquireMedia).toHaveBeenCalledTimes(2);
    expect(FakePeerConnection.instances[0]?.senders[0]?.track).toBeNull();
    mesh.close();
  });

  it("an acquisition that resolves after close() is discarded and stopped", async () => {
    const mesh = await startPeerMesh({
      selfId: "device-host",
      role: "HOST",
      mode: "VIDEO_VOICE",
      cameraEnabled: true,
      microphoneEnabled: true,
      onSignal: () => undefined,
    });
    const pending = deferred<ReturnType<typeof acquisition>>();
    acquireMedia.mockImplementationOnce(() => pending.promise as never);
    const swap = mesh.setPreferences({ ...DEFAULT_CALL_DEVICE_PREFERENCES });
    mesh.close();
    const late = localStream("both");
    pending.resolve(acquisition(late));
    await swap;
    await settle();
    // The late acquisition must never install and never leak: every track it
    // obtained was stopped, and the local stream is still the closed one.
    expect(late.getTracks().every((track) => track.stopCount >= 1)).toBe(true);
    expect(mesh.localStream.getTracks()).not.toContain(late.getTracks()[0]);
  });

  it("two racing device swaps: the obsolete acquisition is stopped, the newer wins", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const host = required(call.meshes.get("device-host"), "host mesh");
    const first = deferred<ReturnType<typeof acquisition>>();
    const second = deferred<ReturnType<typeof acquisition>>();
    acquireMedia.mockImplementationOnce(() => first.promise as never);
    acquireMedia.mockImplementationOnce(() => second.promise as never);
    const swapA = host.setPreferences({ ...DEFAULT_CALL_DEVICE_PREFERENCES });
    const swapB = host.setPreferences({ ...DEFAULT_CALL_DEVICE_PREFERENCES });
    const streamB = localStream("both");
    second.resolve(acquisition(streamB));
    await swapB;
    await settle();
    const streamA = localStream("both");
    first.resolve(acquisition(streamA));
    await swapA;
    await settle();
    // B installed; A arrived after a newer generation and was thrown away.
    expect(
      streamA.getTracks().every((track) => track.stopCount >= 1),
    ).toBe(true);
    expect(streamB.getTracks().every((track) => track.stopCount === 0)).toBe(true);
    expect(host.localStream.getTracks()).toEqual(streamB.getTracks());
  });

  it("a device swap installs the new tracks on the existing senders of every pair", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
      { id: "device-b", role: "GUEST" },
    ]);
    const host = required(call.meshes.get("device-host"), "host mesh");
    const hostConnections = FakePeerConnection.instances.filter((pc) =>
      pc.appliedDescriptions.includes("local:offer"),
    );
    const sendersBefore = hostConnections.map((pc) => pc.senders);
    await host.setPreferences({ ...DEFAULT_CALL_DEVICE_PREFERENCES });
    await settle();
    // Same sender objects, new track objects: a swap never adds senders.
    for (const [index, pc] of hostConnections.entries()) {
      expect(pc.senders).toBe(sendersBefore[index]);
      expect(new Set(pc.senders.map((sender) => sender.track?.id)).size).toBe(2);
    }
  });

  it("a failed replaceTrack surfaces as MP-CALL-017 instead of a silent swap", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    for (const pc of FakePeerConnection.instances) {
      for (const sender of pc.senders) {
        sender.replaceTrackFailure = new Error("replaceTrack refused");
      }
    }
    const host = required(call.meshes.get("device-host"), "host mesh");
    await host.setPreferences({ ...DEFAULT_CALL_DEVICE_PREFERENCES });
    await settle();
    const peer = host.peer("device-a");
    expect(peer?.errorCode).toBe("MP-CALL-017");
    expect(peer?.diagnostic).toContain("replaceTrack");
  });

  it("camera release detaches via replaceTrack(null); re-enable reuses the same sender", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const host = required(call.meshes.get("device-host"), "host mesh");
    const pc = required(
      FakePeerConnection.instances.find((candidate) =>
        candidate.appliedDescriptions.includes("local:offer"),
      ),
      "host pair",
    );
    const videoSender = required(
      pc.senders.find((sender) => sender.track?.kind === "video"),
      "video sender",
    );
    await host.applyCameraTier(tier(false));
    expect(videoSender.replaceTrackCalls).toContain(null);
    expect(host.localStream.getVideoTracks()).toHaveLength(0);

    await host.applyCameraTier(tier(true));
    await settle();
    // The replacement was attached to the SAME sender, and no extra sender
    // was added: the audio m-line was never renegotiated.
    expect(pc.senders).toHaveLength(2);
    expect(pc.senders).toContain(videoSender);
    expect(videoSender.track?.kind).toBe("video");
    expect(videoSender.track?.id).not.toBe("");
    expect(host.localStream.getVideoTracks()).toHaveLength(1);
  });

  it("voice-only mode strips any video the acquisition returned and ignores camera toggles", async () => {
    const mesh = await startPeerMesh({
      selfId: "device-host",
      role: "HOST",
      mode: "VOICE_ONLY",
      cameraEnabled: true,
      microphoneEnabled: true,
      onSignal: () => undefined,
    });
    mesh.reconcile([{ deviceId: "device-a", role: "GUEST" }]);
    await settle();
    expect(mesh.localStream.getVideoTracks()).toHaveLength(0);
    for (const pc of FakePeerConnection.instances) {
      expect(pc.senders.every((sender) => sender.track?.kind === "audio")).toBe(true);
    }
    mesh.setCameraEnabled(true);
    await mesh.applyCameraTier(tier(true));
    await settle();
    expect(mesh.localStream.getVideoTracks()).toHaveLength(0);
    expect(acquireMedia).toHaveBeenCalledTimes(1);
  });

  it("a voice-only device swap never adds a camera", async () => {
    const mesh = await startPeerMesh({
      selfId: "device-host",
      role: "HOST",
      mode: "VOICE_ONLY",
      cameraEnabled: false,
      microphoneEnabled: true,
      onSignal: () => undefined,
    });
    mesh.reconcile([{ deviceId: "device-a", role: "GUEST" }]);
    await settle();
    await mesh.setPreferences({ ...DEFAULT_CALL_DEVICE_PREFERENCES });
    await settle();
    expect(mesh.localStream.getVideoTracks()).toHaveLength(0);
    for (const pc of FakePeerConnection.instances) {
      expect(pc.senders.every((sender) => sender.track?.kind === "audio")).toBe(true);
    }
  });

  it("an aborted signal stops the initial acquisition before any connection opens", async () => {
    const controller = new AbortController();
    controller.abort();
    const stream = localStream("both");
    acquireMedia.mockImplementationOnce(() => Promise.resolve(acquisition(stream)) as never);
    const mesh = await startPeerMesh({
      selfId: "device-host",
      role: "HOST",
      mode: "VIDEO_VOICE",
      cameraEnabled: true,
      microphoneEnabled: true,
      signal: controller.signal,
      onSignal: () => undefined,
    });
    expect(stream.getTracks().every((track) => track.stopCount >= 1)).toBe(true);
    expect(mesh.localStream.getTracks()).toHaveLength(0);
    mesh.reconcile([{ deviceId: "device-a", role: "GUEST" }]);
    await settle();
    expect(mesh.peers()).toHaveLength(0);
  });

  it("an externally ended track revokes capture, detaches senders and blocks restore", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const host = required(call.meshes.get("device-host"), "host mesh");
    const video = required(host.localStream.getVideoTracks()[0], "video track") as unknown as FakeTrack;
    const hostPc = required(
      FakePeerConnection.instances.find((pc) => pc.appliedDescriptions.includes("local:offer")),
      "host pair",
    );
    const videoSender = required(
      hostPc.senders.find((sender) => sender.track?.kind === "video"),
      "video sender",
    );
    video.endExternally();
    await settle();
    // The revoked track is gone from the call and detached from the sender.
    expect(host.localStream.getVideoTracks()).toHaveLength(0);
    expect(videoSender.track).toBeNull();
    // Re-enabling the camera must not restore a device the platform withdrew.
    const acquiresBefore = acquireMedia.mock.calls.length;
    await host.applyCameraTier(tier(true));
    await settle();
    expect(acquireMedia.mock.calls.length).toBe(acquiresBefore);
    expect(host.localStream.getVideoTracks()).toHaveLength(0);
  });

  it("repeated renegotiation pokes are rate limited (MP-CALL-013 after the window budget)", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const host = required(call.meshes.get("device-host"), "host mesh");
    const nowSpy = vi.spyOn(performance, "now").mockReturnValue(10_000);
    for (let index = 0; index < 6; index += 1) {
      host.applySignal({
        signalType: "RENEGOTIATE",
        data: JSON.stringify({ marker: `poke-${String(index)}`, generation: index + 1 }),
        fromDeviceId: "device-a",
        createdHostTimeUs: clock++,
      });
      await settle();
    }
    const peer = host.peer("device-a");
    expect(peer?.errorCode).toBe("MP-CALL-013");
    expect(peer?.state).toBe("failed");
    nowSpy.mockRestore();
  });

  it("signals arriving before reconciliation are buffered, then applied in order", async () => {
    const signals: Array<[string, MeshSignal]> = [];
    const guest = await startPeerMesh({
      selfId: "device-a",
      role: "GUEST",
      mode: "VIDEO_VOICE",
      cameraEnabled: true,
      microphoneEnabled: true,
      onSignal: (to, signal) => {
        signals.push([to, signal]);
      },
    });
    guest.applySignal({
      signalType: "ICE",
      data: JSON.stringify({ candidate: "candidate:1", __mp: { session: "s1", generation: 0 } }),
      fromDeviceId: "device-host",
      createdHostTimeUs: clock++,
    });
    guest.applySignal({
      signalType: "OFFER",
      data: JSON.stringify({ type: "offer", sdp: "offer:pc-1:1", __mp: { session: "s1", generation: 0 } }),
      fromDeviceId: "device-host",
      createdHostTimeUs: clock++,
    });
    guest.reconcile([
      { deviceId: "device-a", role: "GUEST" },
      { deviceId: "device-host", role: "HOST" },
    ]);
    await settle();
    const guestPc = required(FakePeerConnection.instances[0], "guest pair");
    // The candidate that arrived before the offer was flushed after the
    // remote description, not rejected as InvalidStateError.
    expect(guestPc.appliedDescriptions).toContain("remote:offer");
    expect(guestPc.appliedCandidates).toHaveLength(1);
    expect(guest.peer("device-host")?.errorCode).toBeNull();
    expect(signals.some(([, signal]) => signal.signalType === "ANSWER")).toBe(true);
  });

  it("buffered signals for a member that is never seated are dropped", async () => {
    const signals: Array<[string, MeshSignal]> = [];
    const guest = await startPeerMesh({
      selfId: "device-a",
      role: "GUEST",
      mode: "VIDEO_VOICE",
      cameraEnabled: true,
      microphoneEnabled: true,
      onSignal: (to, signal) => {
        signals.push([to, signal]);
      },
    });
    guest.applySignal({
      signalType: "OFFER",
      data: JSON.stringify({ type: "offer", sdp: "offer:pc-1:1" }),
      fromDeviceId: "device-gone",
      createdHostTimeUs: clock++,
    });
    guest.reconcile([{ deviceId: "device-a", role: "GUEST" }]);
    await settle();
    guest.reconcile([
      { deviceId: "device-a", role: "GUEST" },
      { deviceId: "device-gone", role: "GUEST" },
    ]);
    await settle();
    // The removed member's stale offer must not come back to life.
    expect(FakePeerConnection.instances).toHaveLength(1);
    expect(FakePeerConnection.instances[0]?.appliedDescriptions).not.toContain("remote:offer");
    expect(signals.filter(([, signal]) => signal.signalType === "ANSWER")).toHaveLength(0);
  });

  it("an ANSWER with no local offer is ignored, and a duplicate ANSWER is applied once", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const hostPc = required(
      FakePeerConnection.instances.find((pc) => pc.appliedDescriptions.includes("local:offer")),
      "host pair",
    );
    const host = required(call.meshes.get("device-host"), "host mesh");
    const answersBefore = hostPc.appliedDescriptions.filter((entry) => entry === "remote:answer")
      .length;
    host.applySignal({
      signalType: "ANSWER",
      data: JSON.stringify({ type: "answer", sdp: "answer:pc-2" }),
      fromDeviceId: "device-a",
      createdHostTimeUs: clock++,
    });
    await settle();
    expect(
      hostPc.appliedDescriptions.filter((entry) => entry === "remote:answer").length,
    ).toBe(answersBefore);
    expect(host.peer("device-a")?.errorCode).toBeNull();
  });

  it("signals from a retired session are ignored after a restart", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const guestPc = required(
      FakePeerConnection.instances.find((pc) => pc.appliedDescriptions.includes("local:answer")),
      "guest pair",
    );
    const guest = required(call.meshes.get("device-a"), "guest mesh");
    const offersBefore = guestPc.appliedDescriptions.filter((entry) => entry === "remote:offer")
      .length;
    const firstOffer = required(
      call.signals.find(
        ([from, to, signal]) =>
          from === "device-host" && to === "device-a" && signal.signalType === "OFFER",
      ),
      "host offer",
    );
    const retiredSession = (JSON.parse(firstOffer[2].data) as { __mp?: { session?: string } }).__mp
      ?.session;
    expect(retiredSession).toBeTruthy();
    // Restart: the host's new session supersedes the old one.
    guest.applySignal({
      signalType: "RENEGOTIATE",
      data: JSON.stringify({ marker: "restart", generation: 1, session: "host-session-new" }),
      fromDeviceId: "device-host",
      createdHostTimeUs: clock++,
    });
    await settle();
    // A late OFFER from the retired session arrives with fresh bytes.
    guest.applySignal({
      signalType: "OFFER",
      data: JSON.stringify({
        type: "offer",
        sdp: "offer:pc-1:9",
        __mp: { session: retiredSession, generation: 0 },
      }),
      fromDeviceId: "device-host",
      createdHostTimeUs: clock++,
    });
    await settle();
    expect(guest.peer("device-host")?.diagnostic).toBe("stale signal ignored");
    expect(
      guestPc.appliedDescriptions.filter((entry) => entry === "remote:offer").length,
    ).toBe(offersBefore);
  });

  it("Privacy Mode or call end abort during pending startup stops late tracks and cannot restart", async () => {
    const controller = new AbortController();
    const pending = deferred<ReturnType<typeof acquisition>>();
    const late = localStream("both");
    acquireMedia.mockImplementationOnce(() => pending.promise);
    const starting = startPeerMesh({
      selfId: "device-host",
      role: "HOST",
      mode: "VIDEO_VOICE",
      cameraEnabled: true,
      microphoneEnabled: true,
      signal: controller.signal,
      onSignal: () => undefined,
    });
    controller.abort();
    pending.resolve(acquisition(late));
    const mesh = await starting;

    expect(late.getTracks().every((track) => track.stopCount >= 1)).toBe(true);
    expect(mesh.localStream.getTracks()).toHaveLength(0);
    mesh.reconcile([{ deviceId: "device-a", role: "GUEST" }]);
    await settle();
    expect(FakePeerConnection.instances).toHaveLength(0);
    expect(mesh.peers()).toHaveLength(0);

    const acquiresBefore = acquireMedia.mock.calls.length;
    await mesh.setPreferences(DEFAULT_CALL_DEVICE_PREFERENCES);
    await mesh.applyCameraTier(tier(true));
    mesh.setLocalTracksEnabled(true, true);
    await settle();
    expect(acquireMedia).toHaveBeenCalledTimes(acquiresBefore);
    expect(mesh.localStream.getTracks()).toHaveLength(0);
    expect(FakePeerConnection.instances).toHaveLength(0);
  });

  it("camera and microphone disabled during a pending device swap keep late tracks disabled on existing senders", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const host = required(call.meshes.get("device-host"), "host mesh");
    const hostPc = required(
      FakePeerConnection.instances.find((pc) => pc.appliedDescriptions.includes("local:offer")),
      "host pair",
    );
    const videoSender = required(
      hostPc.senders.find((sender) => sender.track?.kind === "video"),
      "video sender",
    );
    const audioSender = required(
      hostPc.senders.find((sender) => sender.track?.kind === "audio"),
      "audio sender",
    );
    const pending = deferred<ReturnType<typeof acquisition>>();
    acquireMedia.mockImplementationOnce(() => pending.promise);
    const swap = host.setPreferences(DEFAULT_CALL_DEVICE_PREFERENCES);
    host.setLocalTracksEnabled(false, false);
    const late = localStream("both");
    pending.resolve(acquisition(late));
    await swap;
    await settle();

    const lateVideo = required(late.getVideoTracks()[0], "late video");
    const lateAudio = required(late.getAudioTracks()[0], "late audio");
    expect(lateVideo.enabled).toBe(false);
    expect(lateAudio.enabled).toBe(false);
    expect(host.localStream.getVideoTracks()[0]).toBe(lateVideo);
    expect(host.localStream.getAudioTracks()[0]).toBe(lateAudio);
    expect(videoSender.track).toBe(lateVideo);
    expect(audioSender.track).toBe(lateAudio);
    expect(videoSender.track?.enabled).toBe(false);
    expect(audioSender.track?.enabled).toBe(false);
  });

  it("turning camera and microphone off during pending tier re-enable keeps the late track disabled", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const host = required(call.meshes.get("device-host"), "host mesh");
    const hostPc = required(
      FakePeerConnection.instances.find((pc) => pc.appliedDescriptions.includes("local:offer")),
      "host pair",
    );
    const videoSender = required(
      hostPc.senders.find((sender) => sender.track?.kind === "video"),
      "video sender",
    );
    const audioSender = required(
      hostPc.senders.find((sender) => sender.track?.kind === "audio"),
      "audio sender",
    );
    const originalAudio = audioSender.track;
    await host.applyCameraTier(tier(false));
    const pending = deferred<ReturnType<typeof acquisition>>();
    acquireMedia.mockImplementationOnce(() => pending.promise);
    const reenable = host.applyCameraTier(tier(true));
    host.setLocalTracksEnabled(false, false);
    const late = localStream("both");
    const lateVideo = required(late.getVideoTracks()[0], "late video");
    const lateAudio = required(late.getAudioTracks()[0], "late audio");
    pending.resolve(acquisition(late));
    await reenable;
    await settle();

    expect(lateVideo.enabled).toBe(false);
    expect(host.localStream.getVideoTracks()[0]).toBe(lateVideo);
    expect(videoSender.track).toBe(lateVideo);
    expect(videoSender.track?.enabled).toBe(false);
    expect(lateAudio.stopCount).toBeGreaterThanOrEqual(1);
    expect(audioSender.track).toBe(originalAudio);
    expect(audioSender.track?.enabled).toBe(false);
  });

  it("a tier release or call end during pending re-enable stops late tracks and cannot restart", async () => {
    const call = await startCall([
      { id: "device-host", role: "HOST" },
      { id: "device-a", role: "GUEST" },
    ]);
    const host = required(call.meshes.get("device-host"), "host mesh");
    const hostPc = required(
      FakePeerConnection.instances.find((pc) => pc.appliedDescriptions.includes("local:offer")),
      "host pair",
    );
    const videoSender = required(
      hostPc.senders.find((sender) => sender.track?.kind === "video"),
      "video sender",
    );
    await host.applyCameraTier(tier(false));

    const superseded = deferred<ReturnType<typeof acquisition>>();
    acquireMedia.mockImplementationOnce(() => superseded.promise);
    const firstReenable = host.applyCameraTier(tier(true));
    const release = host.applyCameraTier(tier(false));
    const lateSuperseded = localStream("both");
    superseded.resolve(acquisition(lateSuperseded));
    await firstReenable;
    await release;
    await settle();
    expect(lateSuperseded.getTracks().every((track) => track.stopCount >= 1)).toBe(true);
    expect(host.localStream.getVideoTracks()).toHaveLength(0);
    expect(videoSender.track).toBeNull();

    const closing = deferred<ReturnType<typeof acquisition>>();
    acquireMedia.mockImplementationOnce(() => closing.promise);
    const secondReenable = host.applyCameraTier(tier(true));
    host.close();
    const lateClosed = localStream("both");
    closing.resolve(acquisition(lateClosed));
    await secondReenable;
    await settle();
    expect(lateClosed.getTracks().every((track) => track.stopCount >= 1)).toBe(true);
    expect(host.localStream.getTracks().every((track) => track.readyState === "ended")).toBe(true);
    expect(host.peers()).toHaveLength(0);

    const acquiresBefore = acquireMedia.mock.calls.length;
    await host.setPreferences(DEFAULT_CALL_DEVICE_PREFERENCES);
    await host.applyCameraTier(tier(true));
    host.setLocalTracksEnabled(true, true);
    await settle();
    expect(acquireMedia).toHaveBeenCalledTimes(acquiresBefore);
    expect(host.localStream.getTracks().every((track) => track.readyState === "ended")).toBe(true);
    expect(hostPc.closed).toBe(true);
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

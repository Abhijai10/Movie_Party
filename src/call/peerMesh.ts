/**
 * M19C: the multi-peer call session.
 *
 * One device, N-1 connections: every authorized member gets its own
 * RTCPeerConnection, its own remote MediaStream, its own exchange state and its
 * own generation counter. SDP and ICE are applied to exactly the connection of
 * the member that produced them — a signal for device B is never handed to
 * device C's connection, including when both are connected.
 *
 * Capture is shared: `getUserMedia` runs ONCE and the same track objects are
 * added to every connection, so a four-person call does not open four cameras.
 *
 * Topology is the ADR-0008 star: the host holds one connection per guest, a
 * guest holds one connection to its host (the only member its roster names).
 * The manager itself is N-1 capable, which is what the pair-level signalling,
 * glare and removal rules below need.
 */

import { senderParametersForTier, trackConstraintsForTier, type CameraTierState } from "./callSession";
import {
  acquireRealCallMedia,
  cameraToggleAction,
  createMoviePartyPeerConnection,
  stopCallStream,
  type CallMode,
  type MoviePartyCallSignalType,
} from "./webrtc";
import {
  DEFAULT_CALL_DEVICE_PREFERENCES,
  type CallDevicePreferences,
} from "./mediaDevices";

export type MeshRole = "HOST" | "GUEST";

export type PeerCallState = "connecting" | "connected" | "reconnecting" | "failed" | "closed";

export type PeerMember = {
  deviceId: string;
  role: MeshRole;
  displayName?: string;
};

export type MeshSignal = {
  signalType: MoviePartyCallSignalType | "RENEGOTIATE";
  data: string;
};

/** What the UI needs to draw one participant's call tile. */
export type PeerCallView = {
  deviceId: string;
  state: PeerCallState;
  /** The member offered (or answered) this pair. Deterministic, never both. */
  offerer: boolean;
  stream: MediaStream;
  errorCode: string | null;
  stats: PeerCallStats | null;
};

export type PeerCallStats = {
  outboundKbps: number;
  inboundKbps: number;
  /** Share of one core the video encoder used over the sample window, 0..1. */
  encodeUtilization: number;
  packetsLost: number;
  roundTripTimeMs: number | null;
};

export type PeerMeshOptions = {
  selfId: string;
  role: MeshRole;
  mode: CallMode;
  cameraEnabled: boolean;
  microphoneEnabled: boolean;
  preferences?: CallDevicePreferences;
  /** Send one signal to exactly this member. */
  onSignal: (toDeviceId: string, signal: MeshSignal) => void;
  onPeersChange?: () => void;
  onLocalCaptureChange?: (media: LocalCaptureSummary) => void;
};

export type LocalCaptureSummary = {
  usedRealMedia: boolean;
  mediaErrorCode: string | null;
  deviceFallback: boolean;
};

export type PeerMesh = {
  readonly selfId: string;
  readonly role: MeshRole;
  readonly localStream: MediaStream;
  readonly capture: LocalCaptureSummary;
  peers(): PeerCallView[];
  peer(deviceId: string): PeerCallView | undefined;
  /** Add connections for new members, close the ones that left. */
  reconcile(members: PeerMember[]): void;
  /** Route one snapshot signal to its sender's connection only. */
  applySignal(signal: MeshSignal & { fromDeviceId: string; createdHostTimeUs: number }): void;
  setCameraEnabled(enabled: boolean): void;
  setMicrophoneEnabled(enabled: boolean): void;
  /** Apply both local toggles at once (what the Cinema controls do). */
  setLocalTracksEnabled(cameraEnabled: boolean, microphoneEnabled: boolean): void;
  setPreferences(preferences: CallDevicePreferences): Promise<void>;
  applyCameraTier(camera: CameraTierState): Promise<void>;
  /** Sample every pair's byte counters; resolves once all reports are read. */
  sampleStats(): Promise<void>;
  close(): void;
};

/**
 * Which side of a pair offers. Host-first keeps the two-person session's
 * direction exactly as V1 had it (host offers, guest answers); among equal
 * roles the smaller device id offers, so a pair never has two offerers.
 */
export function pairOfferer(
  self: { deviceId: string; role: MeshRole },
  peer: { deviceId: string; role: MeshRole },
): boolean {
  if (self.role !== peer.role) {
    return self.role === "HOST";
  }
  return self.deviceId < peer.deviceId;
}

/**
 * Pure stats reduction. Byte counters are cumulative, so a rate needs the
 * previous sample; a first sample reports 0 rather than a fabricated average.
 */
export function parsePeerStats(
  report: Record<string, unknown> | null,
  previous: { bytesSent: number; bytesReceived: number; encodeSeconds: number } | null,
  elapsedMs: number,
): PeerCallStats {
  let bytesSent = 0;
  let bytesReceived = 0;
  let encodeSeconds = 0;
  let packetsLost = 0;
  let roundTripTimeMs: number | null = null;

  for (const value of Object.values(report ?? {})) {
    if (typeof value !== "object" || value === null) {
      continue;
    }
    const record = value as Record<string, unknown>;
    const type = record.type;
    if (type === "outbound-rtp") {
      bytesSent += numberOr(record.bytesSent);
      encodeSeconds += numberOr(record.totalEncodeTime);
    } else if (type === "inbound-rtp") {
      bytesReceived += numberOr(record.bytesReceived);
      packetsLost += numberOr(record.packetsLost);
    } else if (type === "candidate-pair") {
      const rtt = numberOr(record.currentRoundTripTime);
      if (rtt > 0) {
        roundTripTimeMs = Math.round(rtt * 1000);
      }
    }
  }

  const windowMs = Math.max(elapsedMs, 1);
  const deltaSent = previous ? Math.max(bytesSent - previous.bytesSent, 0) : 0;
  const deltaReceived = previous ? Math.max(bytesReceived - previous.bytesReceived, 0) : 0;
  const deltaEncode = previous ? Math.max(encodeSeconds - previous.encodeSeconds, 0) : 0;

  return {
    outboundKbps: Math.round((deltaSent * 8) / windowMs),
    inboundKbps: Math.round((deltaReceived * 8) / windowMs),
    // totalEncodeTime is in seconds; one sample window is one core's budget.
    encodeUtilization: Math.min(deltaEncode / (windowMs / 1000), 1),
    packetsLost,
    roundTripTimeMs,
  };
}

function numberOr(value: unknown): number {
  return typeof value === "number" && Number.isFinite(value) ? value : 0;
}

/** Marker carried inside a RENEGOTIATE payload so a repeat is idempotent. */
function renegotiatePayload(markerId: string, generation: number): string {
  return JSON.stringify({ marker: markerId, generation });
}

type LinkDeps = {
  connection: RTCPeerConnection;
  deviceId: string;
  offerer: boolean;
  localStream: MediaStream;
  now: () => number;
  onSignal: (signal: MeshSignal) => void;
  onChange: () => void;
};

/**
 * One pair. Owns its RTCPeerConnection, remote stream, byte counters and
 * generation. Signals are applied through a serial queue that drops anything
 * queued under an older generation, which is what a peer restart looks like
 * from here.
 */
class PeerLink {
  readonly deviceId: string;
  readonly offerer: boolean;
  readonly remoteStream: MediaStream;
  state: PeerCallState = "connecting";
  errorCode: string | null = null;
  stats: PeerCallStats | null = null;

  private readonly connection: RTCPeerConnection;
  private readonly localStream: MediaStream;
  private readonly now: () => number;
  private readonly onSignal: (signal: MeshSignal) => void;
  private readonly onChange: () => void;
  private queue: Promise<void> = Promise.resolve();
  private generation = 0;
  private lastOfferSdp: string | null = null;
  private lastAnswerSdp: string | null = null;
  private lastAppliedAt = -1;
  private iceRestartAttempted = false;
  private previousCounters: {
    bytesSent: number;
    bytesReceived: number;
    encodeSeconds: number;
  } | null = null;
  private lastSampleAt = 0;
  private closed = false;

  constructor(deps: LinkDeps) {
    this.connection = deps.connection;
    this.deviceId = deps.deviceId;
    this.offerer = deps.offerer;
    this.localStream = deps.localStream;
    this.now = deps.now;
    this.onSignal = deps.onSignal;
    this.onChange = deps.onChange;
    this.remoteStream = new MediaStream();

    for (const track of this.localStream.getTracks()) {
      this.connection.addTrack(track, this.localStream);
    }
    this.connection.ontrack = (event: RTCTrackEvent) => {
      for (const track of event.streams[0]?.getTracks() ?? [event.track]) {
        if (!this.remoteStream.getTracks().includes(track)) {
          this.remoteStream.addTrack(track);
        }
      }
      this.onChange();
    };
    this.connection.onicecandidate = (event) => {
      if (event.candidate) {
        this.onSignal({
          signalType: "ICE",
          data: JSON.stringify(event.candidate.toJSON()),
        });
      }
    };
    this.connection.onconnectionstatechange = () => {
      this.reflectState();
    };
  }

  start(): void {
    if (!this.offerer) {
      return;
    }
    // The marker makes a restarted peer re-offer without waiting for a stale
    // exchange to time out; the peer answers the poke with a fresh offer.
    this.onSignal({ signalType: "RENEGOTIATE", data: renegotiatePayload(this.marker(), 0) });
    this.enqueue(() => this.publishOffer(false));
  }

  private marker(): string {
    return `${this.deviceId}:${String(this.generation)}`;
  }

  private enqueue(work: () => Promise<void>): void {
    const generation = this.generation;
    this.queue = this.queue
      .then(async () => {
        if (this.closed || generation !== this.generation) {
          // Stale generation: the peer restarted after this work was queued.
          return;
        }
        await work();
      })
      .catch(() => undefined);
  }

  /** Queue an incoming signal for this pair. */
  apply(signal: MeshSignal, createdAtMs: number): void {
    if (this.closed) {
      return;
    }
    if (createdAtMs <= this.lastAppliedAt) {
      // Duplicate delivery or an event older than one already applied.
      return;
    }
    this.lastAppliedAt = createdAtMs;
    this.enqueue(() => this.applyNow(signal));
  }

  async applyNow(signal: MeshSignal): Promise<void> {
    if (this.closed) {
      return;
    }
    switch (signal.signalType) {
      case "OFFER": {
        if (this.offerer) {
          // This pair's offerer wins; a competing offer must be a stale copy
          // from before a restart.
          return;
        }
        if (signal.data === this.lastOfferSdp) {
          return;
        }
        this.lastOfferSdp = signal.data;
        if (this.connection.signalingState === "have-local-offer") {
          // Glare safety net: the answerer never offers, so this is a restore
          // path — roll our own offer back and answer theirs.
          await this.connection.setLocalDescription({ type: "rollback" });
        }
        await this.connection.setRemoteDescription(JSON.parse(signal.data) as RTCSessionDescriptionInit);
        const answer = await this.connection.createAnswer();
        await this.connection.setLocalDescription(answer);
        this.onSignal({ signalType: "ANSWER", data: JSON.stringify(answer) });
        break;
      }
      case "ANSWER": {
        if (signal.data === this.lastAnswerSdp) {
          return;
        }
        if (this.connection.signalingState !== "have-local-offer") {
          return;
        }
        this.lastAnswerSdp = signal.data;
        await this.connection.setRemoteDescription(
          JSON.parse(signal.data) as RTCSessionDescriptionInit,
        );
        break;
      }
      case "ICE": {
        const candidate = JSON.parse(signal.data) as RTCIceCandidateInit;
        await this.connection.addIceCandidate(candidate);
        break;
      }
      case "RENEGOTIATE": {
        // A peer restart bumps this pair's generation, which drops every
        // queued signal from before it, and the side that offers produces a
        // fresh offer for the new generation.
        this.generation += 1;
        if (this.offerer) {
          this.enqueue(() => this.publishOffer(true));
        }
        break;
      }
    }
    this.reflectState();
  }

  private async publishOffer(iceRestart: boolean): Promise<void> {
    if (this.closed) {
      return;
    }
    const offer = await this.connection.createOffer(
      iceRestart ? { iceRestart: true } : undefined,
    );
    await this.connection.setLocalDescription(offer);
    this.lastOfferSdp = JSON.stringify(offer);
    this.onSignal({ signalType: "OFFER", data: this.lastOfferSdp });
  }

  /** Re-publish the local track set after a device swap. */
  async replaceTracks(stream: MediaStream): Promise<void> {
    const senders = this.connection.getSenders();
    for (const sender of senders) {
      const kind = sender.track?.kind;
      if (!kind) {
        continue;
      }
      const replacement = stream.getTracks().find((track) => track.kind === kind) ?? null;
      if (sender.track !== replacement) {
        await sender.replaceTrack(replacement).catch(() => undefined);
      }
    }
  }

  async applySenderParameters(camera: CameraTierState): Promise<void> {
    for (const sender of this.connection.getSenders()) {
      if (sender.track?.kind !== "video") {
        continue;
      }
      try {
        const parameters = sender.getParameters();
        await sender.setParameters(senderParametersForTier(camera, parameters));
      } catch {
        // A stack that refuses setParameters keeps the negotiated caps; the
        // camera tier is a preference, not a correctness requirement.
      }
    }
  }

  async sampleStats(): Promise<void> {
    if (this.closed) {
      return;
    }
    const at = this.now();
    const elapsed = this.lastSampleAt === 0 ? 0 : at - this.lastSampleAt;
    this.lastSampleAt = at;
    let report: Record<string, unknown> | null = null;
    try {
      report = (await this.connection.getStats()) as unknown as Record<string, unknown>;
    } catch {
      report = null;
    }
    this.stats = parsePeerStats(report, this.previousCounters, elapsed);
    this.previousCounters = countersOf(report, this.previousCounters);
    this.onChange();
  }

  private reflectState(): void {
    if (this.closed) {
      return;
    }
    const wire = this.connection.connectionState;
    if (wire === "connected") {
      this.state = "connected";
      this.errorCode = null;
      this.iceRestartAttempted = false;
    } else if (wire === "failed") {
      // Explicit fallback: one ICE restart offer, then this pair is reported
      // failed while every other connection and movie sync carry on.
      if (this.offerer && !this.iceRestartAttempted) {
        this.iceRestartAttempted = true;
        this.state = "reconnecting";
        this.enqueue(() => this.publishOffer(true));
      } else {
        this.state = "failed";
        this.errorCode = "MP-CALL-013";
      }
    } else if (wire === "disconnected") {
      this.state = "reconnecting";
    } else if (wire === "closed") {
      this.state = "closed";
    } else if (this.state !== "connected") {
      this.state = "connecting";
    }
    this.onChange();
  }

  close(): void {
    if (this.closed) {
      return;
    }
    this.closed = true;
    this.state = "closed";
    this.connection.ontrack = null;
    this.connection.onicecandidate = null;
    this.connection.onconnectionstatechange = null;
    this.connection.close();
    for (const track of this.remoteStream.getTracks()) {
      this.remoteStream.removeTrack(track);
    }
    this.onChange();
  }
}

function countersOf(
  report: Record<string, unknown> | null,
  fallback: { bytesSent: number; bytesReceived: number; encodeSeconds: number } | null,
): { bytesSent: number; bytesReceived: number; encodeSeconds: number } {
  let bytesSent = 0;
  let bytesReceived = 0;
  let encodeSeconds = 0;
  for (const value of Object.values(report ?? {})) {
    if (typeof value !== "object" || value === null) {
      continue;
    }
    const record = value as Record<string, unknown>;
    if (record.type === "outbound-rtp") {
      bytesSent += numberOr(record.bytesSent);
      encodeSeconds += numberOr(record.totalEncodeTime);
    } else if (record.type === "inbound-rtp") {
      bytesReceived += numberOr(record.bytesReceived);
    }
  }
  if (bytesSent === 0 && bytesReceived === 0 && encodeSeconds === 0 && fallback !== null) {
    return fallback;
  }
  return { bytesSent, bytesReceived, encodeSeconds };
}

/**
 * Start the group session. Capture happens once, here; connections are opened
 * per member by `reconcile`, so the same manager serves a two-person call (one
 * member) and a group.
 */
export async function startPeerMesh(options: PeerMeshOptions): Promise<PeerMesh> {
  const preferences = options.preferences ?? DEFAULT_CALL_DEVICE_PREFERENCES;
  const acquisition = await acquireRealCallMedia(
    options.mode,
    options.cameraEnabled,
    options.microphoneEnabled,
    preferences,
  );

  let capture: LocalCaptureSummary = {
    usedRealMedia: acquisition.usedRealMedia,
    mediaErrorCode: acquisition.errorCode,
    deviceFallback: acquisition.deviceFallback,
  };
  let localStream = acquisition.stream;
  let preferencesNow = preferences;
  let closed = false;
  const links = new Map<string, PeerLink>();

  const notifyCapture = () => options.onLocalCaptureChange?.(capture);
  const notifyPeers = () => options.onPeersChange?.();

  const mesh: PeerMesh = {
    selfId: options.selfId,
    role: options.role,
    get localStream() {
      return localStream;
    },
    get capture() {
      return capture;
    },
    peers() {
      return [...links.values()]
        .filter((link) => link.state !== "closed")
        .map(
          (link): PeerCallView => ({
            deviceId: link.deviceId,
            state: link.state,
            offerer: link.offerer,
            stream: link.remoteStream,
            errorCode: link.errorCode,
            stats: link.stats,
          }),
        );
    },
    peer(deviceId: string) {
      const link = links.get(deviceId);
      if (!link || link.state === "closed") {
        return undefined;
      }
      return {
        deviceId: link.deviceId,
        state: link.state,
        offerer: link.offerer,
        stream: link.remoteStream,
        errorCode: link.errorCode,
        stats: link.stats,
      };
    },
    reconcile(members: PeerMember[]) {
      if (closed) {
        return;
      }
      const wanted = new Map(
        members
          .filter((member) => member.deviceId !== options.selfId)
          .map((member) => [member.deviceId, member]),
      );
      // Removed members: close only that pair, never the others.
      for (const [deviceId, link] of links) {
        if (!wanted.has(deviceId)) {
          link.close();
          links.delete(deviceId);
        }
      }
      for (const [deviceId, member] of wanted) {
        if (links.has(deviceId)) {
          continue;
        }
        const connection = createMoviePartyPeerConnection();
        if (!connection) {
          continue;
        }
        const link = new PeerLink({
          connection,
          deviceId,
          offerer: pairOfferer(
            { deviceId: options.selfId, role: options.role },
            { deviceId: member.deviceId, role: member.role },
          ),
          localStream,
          now: () => performance.now(),
          onSignal: (signal) => { options.onSignal(deviceId, signal); },
          onChange: notifyPeers,
        });
        links.set(deviceId, link);
        link.start();
      }
      notifyPeers();
    },
    applySignal(signal) {
      if (closed || signal.fromDeviceId === options.selfId) {
        return;
      }
      const link = links.get(signal.fromDeviceId);
      if (!link) {
        // A signal from a member that is no longer seated is stale by
        // definition; it must not open a connection.
        return;
      }
      link.apply(signal, signal.createdHostTimeUs);
    },
    setCameraEnabled(enabled: boolean) {
      for (const track of localStream.getVideoTracks()) {
        track.enabled = enabled;
      }
      notifyPeers();
    },
    setMicrophoneEnabled(enabled: boolean) {
      for (const track of localStream.getAudioTracks()) {
        track.enabled = enabled;
      }
      notifyPeers();
    },
    setLocalTracksEnabled(cameraEnabled: boolean, microphoneEnabled: boolean) {
      for (const track of localStream.getVideoTracks()) {
        track.enabled = cameraEnabled;
      }
      for (const track of localStream.getAudioTracks()) {
        track.enabled = microphoneEnabled;
      }
      notifyPeers();
    },
    async setPreferences(next: CallDevicePreferences) {
      if (closed) {
        return;
      }
      preferencesNow = next;
      const hasVideo = localStream.getVideoTracks().length > 0;
      const hasAudio = localStream.getAudioTracks().length > 0;
      if (!hasVideo && !hasAudio) {
        return;
      }
      const cameraWasEnabled = localStream.getVideoTracks().every((track) => track.enabled);
      const microphoneWasEnabled = localStream.getAudioTracks().every(
        (track) => track.enabled,
      );
      // Device changes are a fresh acquisition with the SAME constraints as
      // the call, then one replaceTrack per connection — an audio-only swap
      // must not silently add a camera nobody asked for.
      const { acquireRealCallMedia: acquire } = { acquireRealCallMedia };
      const next_ = await acquire(
        hasVideo ? "VIDEO_VOICE" : "VOICE_ONLY",
        cameraWasEnabled,
        microphoneWasEnabled,
        preferencesNow,
      );
      if (next_.stream.getTracks().length === 0) {
        capture = {
          usedRealMedia: false,
          mediaErrorCode: next_.errorCode,
          deviceFallback: next_.deviceFallback,
        };
        notifyCapture();
        return;
      }
      const previousStream = localStream;
      localStream = next_.stream;
      capture = {
        usedRealMedia: next_.usedRealMedia,
        mediaErrorCode: next_.errorCode,
        deviceFallback: next_.deviceFallback,
      };
      stopCallStream(previousStream);
      await Promise.all([...links.values()].map((link) => link.replaceTracks(localStream)));
      notifyCapture();
      notifyPeers();
    },
    async applyCameraTier(camera: CameraTierState) {
      if (closed) {
        return;
      }
      const tracks = localStream.getVideoTracks();
      for (const track of tracks) {
        const action = cameraToggleAction(track.readyState === "live", camera.enabled);
        if (action === "release") {
          localStream.removeTrack(track);
          track.stop();
        } else if (action === "enable-existing") {
          track.enabled = true;
          await track.applyConstraints(trackConstraintsForTier(camera)).catch(() => undefined);
        }
      }
      if (camera.enabled && localStream.getVideoTracks().length === 0) {
        // A disabled tier released the track; a re-enabled tier needs a fresh
        // camera, and every connection gets it by replaceTrack (no rollback of
        // the connection, no renegotiation of the audio m-line).
        const { acquireRealCallMedia: acquire } = { acquireRealCallMedia };
        const fresh = await acquire(
          "VIDEO_VOICE",
          true,
          localStream.getAudioTracks().length > 0,
          preferencesNow,
        );
        const video = fresh.stream.getVideoTracks()[0];
        if (video) {
          localStream.addTrack(video);
          for (const track of fresh.stream.getAudioTracks()) {
            track.stop();
          }
        }
      }
      await Promise.all([...links.values()].map((link) => link.applySenderParameters(camera)));
      notifyPeers();
    },
    async sampleStats() {
      await Promise.all([...links.values()].map((link) => link.sampleStats()));
    },
    close() {
      if (closed) {
        return;
      }
      closed = true;
      for (const link of links.values()) {
        link.close();
      }
      links.clear();
      // Local capture is released exactly once, after every connection that
      // was using it is closed.
      stopCallStream(localStream);
      notifyPeers();
    },
  };

  notifyCapture();
  return mesh;
}

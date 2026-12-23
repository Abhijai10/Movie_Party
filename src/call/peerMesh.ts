import { pairBinding } from "./pairBinding";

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
  /** Safe, SDP-free description of the last per-pair failure. */
  diagnostic: string | null;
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
  /** Aborts an initial capture that outlives the room or call. */
  signal?: AbortSignal;
  /** Reserve media lanes without opening any unrequested hardware. */
  explicitDevices?: boolean;
  /** Production room identity used for exact physical peer ownership. */
  roomIdentity?: string;
  onDeviceEnded?: (kind: "audio" | "video") => void;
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
  resyncBindings(): void;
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

const MAX_PENDING_CANDIDATES = 32;
const MAX_PENDING_SIGNALS_PER_PEER = 32;
const MAX_PENDING_SIGNAL_PEERS = 32;
const MAX_SEEN_SIGNALS = 64;
const MAX_RETIRED_SESSIONS = 8;
const MAX_SESSION_STATES = 64;
const RENEGOTIATE_WINDOW_MS = 30_000;
const RENEGOTIATE_LIMIT = 5;

/** Metadata carried on the SDP/ICE JSON object, opaque to the Rust relay. */
type SignalMeta = { session: string; generation: number };

type ParsedPayload = {
  payload: Record<string, unknown>;
  meta: SignalMeta | null;
};

type PeerSessionState = {
  current: string | null;
  generation: number;
  retired: Set<string>;
};

function parsePayload(data: string): ParsedPayload | null {
  try {
    const parsed: unknown = JSON.parse(data);
    if (typeof parsed !== "object" || parsed === null || Array.isArray(parsed)) {
      return null;
    }
    const record = parsed as Record<string, unknown>;
    const rawMeta = record.__mp;
    let meta: SignalMeta | null = null;
    if (typeof rawMeta === "object" && rawMeta !== null) {
      const candidate = rawMeta as Record<string, unknown>;
      if (
        typeof candidate.session === "string" &&
        typeof candidate.generation === "number" &&
        Number.isFinite(candidate.generation)
      ) {
        meta = { session: candidate.session, generation: candidate.generation };
      }
    }
    const payload: Record<string, unknown> = { ...record };
    delete payload.__mp;
    return { payload, meta };
  } catch {
    return null;
  }
}

function encodePayload(payload: Record<string, unknown>, meta: SignalMeta): string {
  return JSON.stringify({ ...payload, __mp: meta });
}

function errorName(error: unknown): string {
  if (error instanceof Error && error.name) {
    return error.name;
  }
  return "Error";
}

/** Marker carried inside a RENEGOTIATE payload so a repeat is idempotent. */
function renegotiatePayload(markerId: string, generation: number, session: string, bindingReady: boolean): string {
  return JSON.stringify({ marker: markerId, generation, session, ...(bindingReady ? { bindingReady: true } : {}) });
}

type LinkDeps = {
  connection: RTCPeerConnection;
  deviceId: string;
  offerer: boolean;
  localStream: MediaStream;
  explicitMode?: CallMode;
  sessionId: string;
  peerSessions: PeerSessionState;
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
  diagnostic: string | null = null;
  stats: PeerCallStats | null = null;

  private readonly connection: RTCPeerConnection;
  private readonly adoptOfferedLanes: boolean;
  private readonly localStream: MediaStream;
  private readonly sessionId: string;
  private readonly explicitMode?: CallMode;
  private readonly peerSessions: PeerSessionState;
  private readonly now: () => number;
  private readonly onSignal: (signal: MeshSignal) => void;
  private readonly onChange: () => void;
  private readonly sendersByKind = new Map<"audio" | "video", RTCRtpSender>();
  private readonly trackListeners = new Map<MediaStreamTrack, () => void>();
  private queue: Promise<void> = Promise.resolve();
  private generation = 0;
  private lastOfferSdp: string | null = null;
  private lastAnswerSdp: string | null = null;
  private seenSignals: string[] = [];
  private pendingCandidates: Array<{ candidate: RTCIceCandidateInit; meta: SignalMeta | null }> = [];
  private remoteDescriptionApplied = false;
  private renegotiateOffers: number[] = [];
  private iceRestartAttempted = false;
  private failureLocked = false;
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
    this.sessionId = deps.sessionId;
    this.explicitMode = deps.explicitMode;
    this.peerSessions = deps.peerSessions;
    this.now = deps.now;
    this.onSignal = deps.onSignal;
    this.onChange = deps.onChange;
    this.remoteStream = new MediaStream();

    // Only the designated offerer reserves the m-lines. Creating empty answerer
    // transceivers before setRemoteDescription can leave their senders unassociated
    // (mid=null), even though ICE reports "connected" and capture tracks are live.
    this.adoptOfferedLanes = !!deps.explicitMode && !deps.offerer &&
      typeof this.connection.getTransceivers === "function";
    if (!this.adoptOfferedLanes && deps.explicitMode && typeof this.connection.addTransceiver === "function") {
      for (const kind of ["audio", "video"] as const) {
        if (kind === "video" && deps.explicitMode !== "VIDEO_VOICE") continue;
        const track = this.localStream.getTracks().find((item) => item.kind === kind);
        const lane = this.connection.addTransceiver(track ?? kind, {
          direction: "sendrecv",
          streams: [this.localStream],
        });
        this.sendersByKind.set(kind, lane.sender);
      }
    }
    for (const track of this.localStream.getTracks()) {
      if (this.adoptOfferedLanes) break;
      if ((track.kind === "audio" || track.kind === "video") && this.sendersByKind.has(track.kind)) continue;
      const sender = this.connection.addTrack(track, this.localStream) as
        | RTCRtpSender
        | undefined;
      if (sender && (track.kind === "audio" || track.kind === "video")) {
        this.sendersByKind.set(track.kind, sender);
      }
    }
    // Older/stub RTCPeerConnections may return undefined from addTrack.
    for (const sender of this.connection.getSenders()) {
      const kind = sender.track?.kind;
      if ((kind === "audio" || kind === "video") && !this.sendersByKind.has(kind)) {
        this.sendersByKind.set(kind, sender);
      }
    }
    this.connection.ontrack = (event: RTCTrackEvent) => {
      for (const track of event.streams[0]?.getTracks() ?? [event.track]) {
        if (this.trackListeners.has(track) || track.readyState === "ended") continue;
        this.remoteStream.addTrack(track);
        // Reserved receive lanes exist before a peer starts sending, and
        // the same receiver track can later become muted or live again.
        const changed = () => { if (!this.closed) this.onChange(); };
        const ended = () => {
          this.trackListeners.get(track)?.();
          this.trackListeners.delete(track);
          this.remoteStream.removeTrack(track);
          changed();
        };
        track.addEventListener("mute", changed);
        track.addEventListener("unmute", changed);
        track.addEventListener("ended", ended);
        this.trackListeners.set(track, () => {
          track.removeEventListener("mute", changed);
          track.removeEventListener("unmute", changed);
          track.removeEventListener("ended", ended);
        });
      }
      this.onChange();
    };
    this.connection.onicecandidate = (event) => {
      if (event.candidate && !this.closed) {
        const raw = event.candidate.toJSON();
        this.onSignal({
          signalType: "ICE",
          data: encodePayload(raw as unknown as Record<string, unknown>, this.localMeta()),
        });
      }
    };
    this.connection.onconnectionstatechange = () => {
      this.reflectState();
    };
  }

  private bindingConfirmed = false;

  start(bindingConfirmed = false): void {
    this.bindingConfirmed = bindingConfirmed;
    if (!this.offerer && !this.explicitMode) return;
    // The marker makes a restarted peer re-offer without waiting for a stale
    // exchange to time out; the peer answers the poke with a fresh offer.
    this.onSignal({
      signalType: "RENEGOTIATE",
      data: renegotiatePayload(this.marker(), 0, this.sessionId, bindingConfirmed),
    });
    if (this.offerer) this.enqueue(() => this.publishOffer(false));
  }

  private marker(): string {
    return `${this.deviceId}:${String(this.generation)}`;
  }

  private localMeta(): SignalMeta {
    return { session: this.sessionId, generation: this.generation };
  }

  private retireCurrentSession(): void {
    const state = this.peerSessions;
    if (!state.current) {
      return;
    }
    state.retired.add(state.current);
    if (state.retired.size > MAX_RETIRED_SESSIONS) {
      const oldest = state.retired.values().next().value;
      if (oldest !== undefined) {
        state.retired.delete(oldest);
      }
    }
    state.current = null;
    state.generation = 0;
  }

  /**
   * Adopt a remote session/generation identity and reject signals from a
   * negotiation that has already been superseded. Legacy payloads without
   * metadata are accepted so older peers are not cut off.
   */
  private isStaleMeta(meta: SignalMeta | null): boolean {
    if (!meta) {
      return false;
    }
    const state = this.peerSessions;
    if (state.retired.has(meta.session)) {
      return true;
    }
    if (state.current === null) {
      state.current = meta.session;
      state.generation = meta.generation;
      return false;
    }
    if (meta.session === state.current) {
      if (meta.generation < state.generation) {
        return true;
      }
      state.generation = Math.max(state.generation, meta.generation);
      return false;
    }
    this.retireCurrentSession();
    state.current = meta.session;
    state.generation = meta.generation;
    return false;
  }

  private enqueue(work: () => Promise<void>, generation = this.generation): void {
    this.queue = this.queue
      .then(async () => {
        if (this.isStale(generation)) {
          // Stale generation: the peer restarted after this work was queued.
          return;
        }
        await work();
      })
      .catch((error: unknown) => {
        this.fail("MP-CALL-018", `signaling step failed (${errorName(error)})`);
      });
  }

  /** Queue an incoming signal for this pair. */
  apply(signal: MeshSignal): void {
    if (this.closed) {
      return;
    }
    const key = `${signal.signalType}|${signal.data}`;
    if (this.seenSignals.includes(key)) {
      return;
    }
    this.seenSignals.push(key);
    if (this.seenSignals.length > MAX_SEEN_SIGNALS) {
      this.seenSignals.shift();
    }
    if (signal.signalType === "RENEGOTIATE") {
      // Generation bumps synchronously so every signal queued after this one
      // does not belong to the superseded negotiation.
      this.handleRenegotiate(signal.data);
      this.reflectState();
      return;
    }
    const generation = this.generation;
    this.enqueue(() => this.applyNow(signal, generation), generation);
  }

  private handleRenegotiate(data: string): void {
    let session: string | null = null;
    let generation: number | null = null;
    let bindingReady = false;
    try {
      const parsed: unknown = JSON.parse(data);
      if (typeof parsed === "object" && parsed !== null) {
        const record = parsed as Record<string, unknown>;
        bindingReady = record.bindingReady === true;
        if (typeof record.session === "string" && record.session.length > 0) {
          session = record.session;
        }
        if (typeof record.generation === "number" && Number.isFinite(record.generation)) {
          generation = record.generation;
        }
      }
    } catch {
      // Malformed marker: treat as a legacy poke below rather than crashing.
    }
    const state = this.peerSessions;
    if (session) {
      if (state.retired.has(session)) {
        this.diagnostic = "stale renegotiation ignored";
        return;
      }
      if (state.current === null) {
        state.current = session;
        state.generation = generation ?? 0;
      } else if (session === state.current) {
        if (generation !== null && generation < state.generation) {
          this.diagnostic = "stale renegotiation ignored";
          return;
        }
        if (generation !== null) {
          state.generation = Math.max(state.generation, generation);
        }
      } else {
        this.retireCurrentSession();
        state.current = session;
        state.generation = generation ?? 0;
      }
    } else if (generation !== null) {
      if (generation < state.generation) {
        this.diagnostic = "stale renegotiation ignored";
        return;
      }
      state.generation = Math.max(state.generation, generation);
    }
    // The discovery exchange already gave each side a new physical leg. Its
    // first data marker still selects the peer in the native room ledger,
    // but is NOT an ICE restart request. Restarting here races the first SDP
    // and trickled candidates with a second set of ICE credentials.
    if (this.bindingConfirmed && bindingReady && session && generation === 0) return;
    if (this.errorCode === "MP-CALL-018" || this.errorCode === "MP-CALL-013") {
      this.failureLocked = false;
      this.errorCode = null;
      this.diagnostic = null;
      this.iceRestartAttempted = false;
    }
    this.generation += 1;
    this.remoteDescriptionApplied = false;
    if (this.offerer) {
      const now = this.now();
      this.renegotiateOffers = this.renegotiateOffers.filter(
        (at) => now - at < RENEGOTIATE_WINDOW_MS,
      );
      if (this.renegotiateOffers.length >= RENEGOTIATE_LIMIT) {
        this.fail("MP-CALL-013", "renegotiation limit exceeded");
        return;
      }
      this.renegotiateOffers.push(now);
      this.enqueue(() => this.publishOffer(true));
    }
  }

  async applyNow(signal: MeshSignal, generation: number): Promise<void> {
    if (this.isStale(generation)) {
      return;
    }
    const parsed = parsePayload(signal.data);
    if (!parsed) {
      this.fail("MP-CALL-018", `${signal.signalType} payload was not valid JSON`);
      return;
    }
    if (this.isStaleMeta(parsed.meta)) {
      this.diagnostic = "stale signal ignored";
      return;
    }
    switch (signal.signalType) {
      case "OFFER": {
        if (this.offerer) {
          // This pair's offerer wins; a competing offer must be a stale copy
          // from before a restart.
          return;
        }
        const sdpText = JSON.stringify(parsed.payload);
        if (sdpText === this.lastOfferSdp) {
          return;
        }
        const signalingState = this.connection.signalingState;
        if (signalingState === "have-remote-offer") {
          // Duplicate negotiation already in progress; never apply twice.
          return;
        }
        if (signalingState === "have-local-offer") {
          // Glare safety net: the answerer never offers, so this is a restore
          // path — roll our own offer back and answer theirs.
          await this.connection.setLocalDescription({ type: "rollback" });
        }
        this.lastOfferSdp = sdpText;
        await this.connection.setRemoteDescription(
          parsed.payload as unknown as RTCSessionDescriptionInit,
        );
        if (this.isStale(generation)) {
          return;
        }
        this.remoteDescriptionApplied = true;
        await this.flushPendingCandidates();
        if (this.isStale(generation)) {
          return;
        }
        if (this.adoptOfferedLanes) {
          for (const lane of this.connection.getTransceivers()) {
            const kind = lane.receiver.track.kind;
            if (lane.mid == null || (kind !== "audio" && kind !== "video") ||
                (kind === "video" && this.explicitMode !== "VIDEO_VOICE")) continue;
            // Include a sending direction in the answer while capture is off.
            // replaceTrack(null) keeps the reserved lane silent and needs no permission.
            lane.direction = "sendrecv";
            this.sendersByKind.set(kind, lane.sender);
          }
          await this.replaceTracks(this.localStream);
          if (this.isStale(generation)) return;
        }
        const answer = await this.connection.createAnswer();
        await this.connection.setLocalDescription(answer);
        if (this.isStale(generation)) {
          return;
        }
        this.onSignal({
          signalType: "ANSWER",
          data: encodePayload(
            answer as unknown as Record<string, unknown>,
            this.localMeta(),
          ),
        });
        break;
      }
      case "ANSWER": {
        const sdpText = JSON.stringify(parsed.payload);
        if (sdpText === this.lastAnswerSdp) {
          return;
        }
        if (this.connection.signalingState !== "have-local-offer") {
          return;
        }
        this.lastAnswerSdp = sdpText;
        await this.connection.setRemoteDescription(
          parsed.payload as unknown as RTCSessionDescriptionInit,
        );
        if (this.isStale(generation)) {
          return;
        }
        this.remoteDescriptionApplied = true;
        await this.flushPendingCandidates();
        break;
      }
      case "ICE": {
        const candidate = parsed.payload as unknown as RTCIceCandidateInit;
        if (!this.remoteDescriptionApplied) {
          if (this.pendingCandidates.length >= MAX_PENDING_CANDIDATES) {
            this.pendingCandidates.shift();
            this.diagnostic = "pending ICE queue overflow";
          }
          this.pendingCandidates.push({ candidate, meta: parsed.meta });
          break;
        }
        await this.addCandidateChecked(candidate);
        break;
      }
    }
    this.reflectState();
  }

  private async flushPendingCandidates(): Promise<void> {
    const pending = this.pendingCandidates;
    this.pendingCandidates = [];
    for (const entry of pending) {
      if (this.closed) {
        return;
      }
      if (this.isStaleMeta(entry.meta)) {
        continue;
      }
      await this.addCandidateChecked(entry.candidate);
    }
  }

  private async addCandidateChecked(candidate: RTCIceCandidateInit): Promise<void> {
    try {
      await this.connection.addIceCandidate(candidate);
    } catch (error) {
      this.fail("MP-CALL-018", `ICE candidate rejected (${errorName(error)})`);
    }
  }

  private async publishOffer(iceRestart: boolean): Promise<void> {
    if (this.closed) {
      return;
    }
    const generation = this.generation;
    const offer = await this.connection.createOffer(
      iceRestart ? { iceRestart: true } : undefined,
    );
    if (this.isStale(generation)) return;
    await this.connection.setLocalDescription(offer);
    if (this.isStale(generation)) return;
    this.lastOfferSdp = JSON.stringify(offer);
    this.onSignal({
      signalType: "OFFER",
      data: encodePayload(offer as unknown as Record<string, unknown>, this.localMeta()),
    });
  }

  /**
   * Re-publish the local track set after a device swap or camera release.
   * Senders are tracked per kind so a released kind can be re-attached later
   * even when its sender's current track is null.
   */
  async replaceTracks(stream: MediaStream): Promise<void> {
    if (this.closed) {
      return;
    }
    const desired: Record<"audio" | "video", MediaStreamTrack | null> = {
      audio: stream.getAudioTracks()[0] ?? null,
      video: stream.getVideoTracks()[0] ?? null,
    };
    const failed: string[] = [];
    for (const kind of ["audio", "video"] as const) {
      const replacement = desired[kind];
      const sender = this.sendersByKind.get(kind);
      if (!sender) {
        if (this.adoptOfferedLanes || !replacement) {
          continue;
        }
        try {
          const added = this.connection.addTrack(replacement, stream) as
            | RTCRtpSender
            | undefined;
          if (added) {
            this.sendersByKind.set(kind, added);
            continue;
          }
          const found = this.connection
            .getSenders()
            .find((candidate) => candidate.track?.kind === kind);
          if (found) {
            this.sendersByKind.set(kind, found);
            continue;
          }
          failed.push(kind);
        } catch {
          failed.push(kind);
        }
        continue;
      }
      if (sender.track === replacement) {
        continue;
      }
      try {
        await sender.replaceTrack(replacement);
      } catch {
        failed.push(kind);
      }
    }
    if (failed.length > 0) {
      this.fail("MP-CALL-017", `replaceTrack failed for ${failed.join(", ")} sender(s)`);
    }
  }

  async applySenderParameters(camera: CameraTierState): Promise<void> {
    if (this.closed) {
      return;
    }
    const sender =
      this.sendersByKind.get("video") ??
      this.connection.getSenders().find((candidate) => candidate.track?.kind === "video");
    if (!sender) {
      return;
    }
    try {
      const parameters = sender.getParameters();
      await sender.setParameters(senderParametersForTier(camera, parameters));
    } catch {
      // A stack that refuses setParameters keeps the negotiated caps; the
      // camera tier is a preference, not a correctness requirement.
      this.diagnostic = "camera tier parameters rejected";
      this.onChange();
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

  private isStale(generation: number): boolean {
    return this.closed || generation !== this.generation;
  }

  private fail(code: string, diagnostic: string): void {
    if (this.closed) {
      return;
    }
    this.failureLocked = true;
    this.state = "failed";
    this.errorCode = code;
    this.diagnostic = diagnostic;
    this.onChange();
  }

  private reflectState(): void {
    if (this.closed) {
      return;
    }
    const wire = this.connection.connectionState;
    if (wire === "closed") {
      this.state = "closed";
      this.onChange();
      return;
    }
    if (this.failureLocked) {
      this.onChange();
      return;
    }
    if (wire === "connected") {
      this.state = "connected";
      this.errorCode = null;
      this.diagnostic = null;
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
        this.diagnostic = "pair failed after one ICE restart";
      }
    } else if (wire === "disconnected") {
      this.state = "reconnecting";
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
    this.pendingCandidates = [];
    this.seenSignals = [];
    this.sendersByKind.clear();
    this.connection.ontrack = null;
    this.connection.onicecandidate = null;
    this.connection.onconnectionstatechange = null;
    this.connection.close();
    for (const [track, remove] of this.trackListeners) {
      remove();
      this.remoteStream.removeTrack(track);
    }
    this.trackListeners.clear();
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

function meshSessionId(): string {
  const cryptoObj = globalThis.crypto as { randomUUID?: () => string } | undefined;
  if (cryptoObj && typeof cryptoObj.randomUUID === "function") {
    return cryptoObj.randomUUID();
  }
  return `session-${Math.random().toString(36).slice(2)}`;
}

type EndableTrack = MediaStreamTrack & {
  addEventListener?: (
    type: string,
    listener: () => void,
    options?: AddEventListenerOptions,
  ) => void;
};

/**
 * Start the group session. Capture happens once, here; connections are opened
 * per member by `reconcile`, so the same manager serves a two-person call (one
 * member) and a group.
 */
export async function startPeerMesh(options: PeerMeshOptions): Promise<PeerMesh> {
  // The shipping room always uses opt-in acquisition. The old mode-driven
  // branch remains reachable in development to exercise legacy diagnostics,
  // but is not part of the built cinema/phone bundle.
  const explicit = import.meta.env.PROD || options.explicitDevices === true;
  const preferences = options.preferences ?? DEFAULT_CALL_DEVICE_PREFERENCES;
  const acquisition = explicit && !options.cameraEnabled && !options.microphoneEnabled
    ? { stream: new MediaStream(), usedRealMedia: false, errorCode: null, deviceFallback: false }
    : await acquireRealCallMedia(options.mode, options.cameraEnabled, options.microphoneEnabled,
      preferences, explicit ? { signal: options.signal } : undefined);

  const intentionallyStopped = new WeakSet();
  const stopOwnedTrack = (track: MediaStreamTrack) => {
    intentionallyStopped.add(track);
    track.stop();
  };
  const stopOwnedStream = (stream: MediaStream) => {
    for (const track of stream.getTracks()) {
      intentionallyStopped.add(track);
    }
    stopCallStream(stream);
  };
  const stripTracks = (
    stream: MediaStream,
    predicate: (track: MediaStreamTrack) => boolean,
  ) => {
    for (const track of stream.getTracks()) {
      if (predicate(track)) {
        stream.removeTrack(track);
        stopOwnedTrack(track);
      }
    }
  };

  let closed = Boolean(options.signal?.aborted);
  let localStream: MediaStream;
  if (closed) {
    stopOwnedStream(acquisition.stream);
    localStream = new MediaStream();
  } else {
    localStream = acquisition.stream;
    if (options.mode !== "VIDEO_VOICE") {
      // Audio-only calls never acquire or keep a camera track, even if a
      // synthetic acquisition returned one.
      stripTracks(localStream, (track) => track.kind === "video");
    }
  }

  let capture: LocalCaptureSummary = {
    usedRealMedia: acquisition.usedRealMedia,
    mediaErrorCode: acquisition.errorCode,
    deviceFallback: acquisition.deviceFallback,
  };
  let preferencesNow = preferences;
  let captureGeneration = 0;
  const isStaleCapture = (generation: number): boolean =>
    closed || generation !== captureGeneration;
  const captureRevoked = { video: false, audio: false };
  const isRevoked = (kind: "audio" | "video"): boolean => captureRevoked[kind];
  let desiredCameraEnabled =
    options.mode === "VIDEO_VOICE" &&
    localStream.getVideoTracks().some((track) => track.enabled);
  let desiredMicrophoneEnabled = localStream
    .getAudioTracks()
    .some((track) => track.enabled);
  const bindings = new Map<string, ReturnType<typeof pairBinding>>();
  const links = new Map<string, PeerLink>();
  const pendingSignals = new Map<
    string,
    Array<MeshSignal & { fromDeviceId: string; createdHostTimeUs: number }>
  >();
  const peerSessionStates = new Map<string, PeerSessionState>();

  const notifyCapture = () => options.onLocalCaptureChange?.(capture);
  const notifyPeers = () => options.onPeersChange?.();

  const sessionStateFor = (deviceId: string): PeerSessionState => {
    let state = peerSessionStates.get(deviceId);
    if (!state) {
      state = { current: null, generation: 0, retired: new Set<string>() };
      peerSessionStates.set(deviceId, state);
      if (peerSessionStates.size > MAX_SESSION_STATES) {
        for (const [id] of peerSessionStates) {
          if (id !== deviceId && !links.has(id)) {
            peerSessionStates.delete(id);
            break;
          }
        }
      }
    }
    return state;
  };

  const retirePeerSession = (deviceId: string) => {
    const state = peerSessionStates.get(deviceId);
    if (!state?.current) {
      return;
    }
    state.retired.add(state.current);
    if (state.retired.size > MAX_RETIRED_SESSIONS) {
      const oldest = state.retired.values().next().value;
      if (oldest !== undefined) {
        state.retired.delete(oldest);
      }
    }
    state.current = null;
    state.generation = 0;
  };

  let trackSync = Promise.resolve();
  const syncLinks = () => {
    trackSync = trackSync.then(async () => {
      if (!closed) await Promise.all([...links.values()].map((link) => link.replaceTracks(localStream)));
    });
    return trackSync;
  };

  const renewExplicitCapture = async (force: boolean) => {
    const generation = ++captureGeneration;
    stripTracks(localStream, (track) => track.kind === "audio"
      ? !desiredMicrophoneEnabled : !desiredCameraEnabled);
    void syncLinks();
    notifyPeers();
    const wantVideo = desiredCameraEnabled && !captureRevoked.video &&
      (force || localStream.getVideoTracks().length === 0);
    const wantAudio = desiredMicrophoneEnabled && !captureRevoked.audio &&
      (force || localStream.getAudioTracks().length === 0);
    if (!wantVideo && !wantAudio) return;
    const result = await acquireRealCallMedia(options.mode, wantVideo, wantAudio, preferencesNow, {
      signal: options.signal,
    });
    if (isStaleCapture(generation) || options.signal?.aborted) {
      stopOwnedStream(result.stream);
      return;
    }
    const acquired = result.stream.getTracks();
    for (const track of acquired) {
      if ((track.kind === "audio" && !wantAudio) || (track.kind === "video" && !wantVideo)) {
        stopOwnedTrack(track);
        continue;
      }
      stripTracks(localStream, (previous) => previous.kind === track.kind);
      localStream.addTrack(track);
      watchTrack(track);
    }
    capture = { usedRealMedia: acquired.length > 0, mediaErrorCode: result.errorCode,
      deviceFallback: result.deviceFallback };
    notifyCapture();
    if (wantAudio && localStream.getAudioTracks().length === 0) {
      captureRevoked.audio = true;
      desiredMicrophoneEnabled = false;
      options.onDeviceEnded?.("audio");
    }
    if (wantVideo && localStream.getVideoTracks().length === 0) {
      captureRevoked.video = true;
      desiredCameraEnabled = false;
      options.onDeviceEnded?.("video");
    }
    await syncLinks();
    if (isStaleCapture(generation)) return;
    notifyPeers();
  };

  const handleTrackEnded = (track: MediaStreamTrack) => {
    if (closed || intentionallyStopped.has(track)) {
      return;
    }
    if (track.kind === "video") {
      captureRevoked.video = true;
    } else if (track.kind === "audio") {
      captureRevoked.audio = true;
    }
    // Cancel any acquisition still in flight: it must not restore a device the
    // user or platform just withdrew.
    captureGeneration += 1;
    if (localStream.getTracks().includes(track)) {
      localStream.removeTrack(track);
      void syncLinks();
    }
    if (explicit && (track.kind === "audio" || track.kind === "video")) {
      if (track.kind === "audio") desiredMicrophoneEnabled = false;
      else desiredCameraEnabled = false;
      options.onDeviceEnded?.(track.kind);
    }
    notifyPeers();
  };

  const watchTrack = (track: MediaStreamTrack) => {
    const target = track as EndableTrack;
    if (typeof target.addEventListener === "function") {
      target.addEventListener(
        "ended",
        () => {
          handleTrackEnded(track);
        },
        { once: true },
      );
    }
  };

  if (!closed) {
    for (const track of localStream.getTracks()) {
      watchTrack(track);
    }
  }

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
            diagnostic: link.diagnostic,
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
        diagnostic: link.diagnostic,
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
      // Removed members: close only that pair, never the others. Pending
      // signals and negotiation identity for a removed member are dropped too.
      for (const [deviceId, link] of links) {
        if (!wanted.has(deviceId)) {
          bindings.get(deviceId)?.close(); bindings.delete(deviceId);
          link.close();
          links.delete(deviceId);
          pendingSignals.delete(deviceId);
          retirePeerSession(deviceId);
        }
      }
      for (const [deviceId, member] of wanted) {
        if (links.has(deviceId)) {
          continue;
        }
        const id = meshSessionId();
        const createLeg = (
          connection: RTCPeerConnection,
          sessionId: string,
        ) => {
          const leg: PeerLink = new PeerLink({
            connection,
            deviceId,
            offerer: pairOfferer(
              { deviceId: options.selfId, role: options.role },
              { deviceId: member.deviceId, role: member.role },
            ),
            localStream,
            explicitMode: explicit ? options.mode : undefined,
            sessionId,
            peerSessions: sessionStateFor(deviceId),
            now: () => performance.now(),
            onSignal: (signal) => {
              if (links.get(deviceId) !== leg) return;
              if (options.roomIdentity) bindings.get(deviceId)?.send(signal);
              else options.onSignal(deviceId, signal);
            },
            onChange: notifyPeers,
          });
          return leg;
        };
        const connection = createMoviePartyPeerConnection();
        if (!connection) continue;
        let link = createLeg(connection, id);
        links.set(deviceId, link);
        let bound = false;
        const binding = options.roomIdentity
          ? pairBinding(
              options.roomIdentity,
              id,
              meshSessionId,
              (signal) => {
                options.onSignal(deviceId, signal);
              },
              () => {
                if (bound) {
                  // A different physical endpoint has just answered a fresh discovery
                  // challenge (e.g. returning from Privacy). Never reuse old ICE/DTLS
                  // or obsolete SDP lanes with its replacement. Keep the room capture.
                  link.close();
                  links.delete(deviceId);
                  retirePeerSession(deviceId);
                  const replacementConnection = createMoviePartyPeerConnection();
                  if (!replacementConnection) {
                    bindings.get(deviceId)?.close();
                    bindings.delete(deviceId);
                    return;
                  }
                  link = createLeg(replacementConnection, meshSessionId());
                  links.set(deviceId, link);
                }
                bound = true;
                link.start(true);
              },
              (signal) => {
                link.apply(signal);
              },
            )
          : null;
        if (binding) {
          bindings.set(deviceId, binding);
          binding.start();
        } else link.start();
        const buffered = pendingSignals.get(deviceId);
        if (buffered) {
          pendingSignals.delete(deviceId);
          for (const signal of buffered) {
            if(binding) binding.receive(signal); else link.apply(signal);
          }
        }
      }
      notifyPeers();
    },
    applySignal(signal) {
      if (closed || signal.fromDeviceId === options.selfId) {
        return;
      }
      const link = links.get(signal.fromDeviceId);
      if (!link) {
        // A signal that arrives before local participant reconciliation (or
        // from a member that is no longer seated) is buffered without ever
        // opening a connection. It is applied only if a later reconcile seats
        // that member, and dropped when the member is removed.
        if (
          !pendingSignals.has(signal.fromDeviceId) &&
          pendingSignals.size >= MAX_PENDING_SIGNAL_PEERS
        ) {
          return;
        }
        const queue = pendingSignals.get(signal.fromDeviceId) ?? [];
        if (queue.length >= MAX_PENDING_SIGNALS_PER_PEER) {
          queue.shift();
        }
        queue.push(signal);
        pendingSignals.set(signal.fromDeviceId, queue);
        return;
      }
      const binding=bindings.get(signal.fromDeviceId);
      if(binding)binding.receive(signal);else link.apply(signal);
    },
    resyncBindings() { for(const b of bindings.values()) b.resync(); },
    setCameraEnabled(enabled: boolean) {
      mesh.setLocalTracksEnabled(enabled, desiredMicrophoneEnabled);
    },
    setMicrophoneEnabled(enabled: boolean) {
      mesh.setLocalTracksEnabled(desiredCameraEnabled, enabled);
    },
    setLocalTracksEnabled(cameraEnabled: boolean, microphoneEnabled: boolean) {
      if (closed) {
        return;
      }
      if (explicit) {
        const video = options.mode === "VIDEO_VOICE" && cameraEnabled;
        if (video === desiredCameraEnabled && microphoneEnabled === desiredMicrophoneEnabled) return;
        if (video && !desiredCameraEnabled) captureRevoked.video = false;
        if (microphoneEnabled && !desiredMicrophoneEnabled) captureRevoked.audio = false;
        desiredCameraEnabled = video;
        desiredMicrophoneEnabled = microphoneEnabled;
        void renewExplicitCapture(false);
        return;
      }
      if (options.mode === "VIDEO_VOICE") {
        desiredCameraEnabled = cameraEnabled;
        for (const track of localStream.getVideoTracks()) {
          track.enabled = cameraEnabled;
        }
      }
      desiredMicrophoneEnabled = microphoneEnabled;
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
      if (explicit) {
        await renewExplicitCapture(true);
        return;
      }
      const videoTracks = localStream
        .getVideoTracks()
        .filter((track) => track.readyState === "live");
      const audioTracks = localStream
        .getAudioTracks()
        .filter((track) => track.readyState === "live");
      const hasVideo =
        options.mode === "VIDEO_VOICE" &&
        !captureRevoked.video &&
        videoTracks.length > 0;
      const hasAudio = !captureRevoked.audio && audioTracks.length > 0;
      if (!hasVideo && !hasAudio) {
        return;
      }
      const cameraWasEnabled = hasVideo && desiredCameraEnabled;
      const microphoneWasEnabled = hasAudio && desiredMicrophoneEnabled;
      // Device changes are a fresh acquisition with the SAME constraints as
      // the call, then one replaceTrack per connection — an audio-only swap
      // must not silently add a camera nobody asked for.
      const generation = ++captureGeneration;
      const { acquireRealCallMedia: acquire } = { acquireRealCallMedia };
      const next_ = await acquire(
        hasVideo ? "VIDEO_VOICE" : "VOICE_ONLY",
        cameraWasEnabled,
        microphoneWasEnabled,
        preferencesNow,
      );
      if (isStaleCapture(generation)) {
        // An obsolete acquisition releases everything it obtained.
        stopOwnedStream(next_.stream);
        return;
      }
      if (options.mode !== "VIDEO_VOICE" || captureRevoked.video) {
        stripTracks(next_.stream, (track) => track.kind === "video");
      }
      if (captureRevoked.audio) {
        stripTracks(next_.stream, (track) => track.kind === "audio");
      }
      for (const track of next_.stream.getTracks()) {
        if (track.kind === "video") {
          track.enabled = desiredCameraEnabled;
        } else if (track.kind === "audio") {
          track.enabled = desiredMicrophoneEnabled;
        }
      }
      if (next_.stream.getTracks().length === 0) {
        stopOwnedStream(next_.stream);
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
      for (const track of localStream.getTracks()) {
        watchTrack(track);
      }
      capture = {
        usedRealMedia: next_.usedRealMedia,
        mediaErrorCode: next_.errorCode,
        deviceFallback: next_.deviceFallback,
      };
      await syncLinks();
      stopOwnedStream(previousStream);
      notifyCapture();
      notifyPeers();
    },
    async applyCameraTier(camera: CameraTierState) {
      if (closed || options.mode !== "VIDEO_VOICE") {
        return;
      }
      if (explicit) {
        await Promise.all([
          ...localStream.getVideoTracks().map((track) =>
            track.applyConstraints(trackConstraintsForTier(camera)).catch(() => undefined)),
          ...[...links.values()].map((link) => link.applySenderParameters(camera)),
        ]);
        return;
      }
      const generation = ++captureGeneration;
      const tracks = localStream.getVideoTracks();
      for (const track of tracks) {
        if (track.readyState !== "live" && !intentionallyStopped.has(track)) {
          captureRevoked.video = true;
          localStream.removeTrack(track);
          continue;
        }
        const action = cameraToggleAction(track.readyState === "live", camera.enabled);
        if (action === "release") {
          localStream.removeTrack(track);
          stopOwnedTrack(track);
        } else if (action === "enable-existing") {
          track.enabled = desiredCameraEnabled;
          await track.applyConstraints(trackConstraintsForTier(camera)).catch(() => undefined);
        }
      }
      if (isStaleCapture(generation)) {
        return;
      }
      if (
        camera.enabled &&
        !captureRevoked.video &&
        localStream.getVideoTracks().length === 0
      ) {
        // A disabled tier released the track; a re-enabled tier needs a fresh
        // camera, and every connection gets it by replaceTrack (no rollback of
        // the connection, no renegotiation of the audio m-line).
        const { acquireRealCallMedia: acquire } = { acquireRealCallMedia };
        const fresh = await acquire(
          "VIDEO_VOICE",
          desiredCameraEnabled,
          desiredMicrophoneEnabled &&
            localStream.getAudioTracks().length > 0 &&
            !captureRevoked.audio,
          preferencesNow,
        );
        if (isStaleCapture(generation) || isRevoked("video")) {
          stopOwnedStream(fresh.stream);
          return;
        }
        const video = fresh.stream.getVideoTracks()[0];
        if (video) {
          video.enabled = desiredCameraEnabled;
          localStream.addTrack(video);
          watchTrack(video);
          for (const other of fresh.stream.getTracks()) {
            if (other !== video) {
              fresh.stream.removeTrack(other);
              stopOwnedTrack(other);
            }
          }
        } else {
          stopOwnedStream(fresh.stream);
        }
      }
      // Release detaches via replaceTrack(null); re-enable re-attaches the
      // replacement track to the existing video sender on every pair.
      await syncLinks();
      await Promise.all(
        [...links.values()].map((link) => link.applySenderParameters(camera)),
      );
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
      captureGeneration += 1;
      for (const link of links.values()) {
        link.close();
      }
      for (const binding of bindings.values()) binding.close();
      bindings.clear();
      links.clear();
      pendingSignals.clear();
      // Local capture is released exactly once, after every connection that
      // was using it is closed.
      for (const track of localStream.getTracks()) {
        intentionallyStopped.add(track);
      }
      stopCallStream(localStream);
      notifyPeers();
    },
  };

  notifyCapture();
  return mesh;
}

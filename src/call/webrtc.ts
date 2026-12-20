export type CallMode = "VIDEO_VOICE" | "VOICE_ONLY" | "OFF";

export type MoviePartyCallSignalType = "OFFER" | "ANSWER" | "ICE";

export type MoviePartyCallSignal = {
  signalType: MoviePartyCallSignalType;
  data: string;
};

export type CallConnectionStatus =
  "connecting" | "connected" | "degraded" | "reconnecting" | "unavailable" | "ended";

export type { CallMediaIntent };

import {
  DEFAULT_CALL_DEVICE_PREFERENCES,
  buildCallMediaConstraints,
  buildCallMediaIntent as buildCallMediaIntentInDevices,
  deviceToggleAction,
  type CallDevicePreferences,
  type CallMediaIntent,
} from "./mediaDevices";

export type LocalCallLoopbackResult = {
  connected: boolean;
  status: CallConnectionStatus;
  localTrackKinds: string[];
  remoteTrackKinds: string[];
  signals: MoviePartyCallSignal[];
  usedRealMedia: boolean;
  errorCode: string | null;
};

/**
 * What the wire can carry for a call mode — the acquisition contract.
 *
 * Hardware-facing constraints live in `mediaDevices.ts` (device choice,
 * processing flags); this stays the wire-level answer used by the loopback
 * and the compatibility tests.
 */
export function buildCallMediaIntent(mode: CallMode): CallMediaIntent {
  return buildCallMediaIntentInDevices(mode);
}

export function createMoviePartyPeerConnection(): RTCPeerConnection | null {
  if (typeof RTCPeerConnection === "undefined") {
    return null;
  }

  return new RTCPeerConnection({
    iceServers: [],
    bundlePolicy: "max-bundle",
  });
}

export function createSyntheticCallStream(
  mode: CallMode,
  cameraEnabled: boolean,
  microphoneEnabled: boolean,
): { stream: MediaStream; usedSyntheticMedia: boolean } {
  const stream = new MediaStream();

  if (mode === "OFF") {
    return { stream, usedSyntheticMedia: true };
  }

  const audioTrack = createSyntheticAudioTrack();
  if (audioTrack) {
    audioTrack.enabled = microphoneEnabled;
    stream.addTrack(audioTrack);
  }

  if (mode === "VIDEO_VOICE" && cameraEnabled) {
    const videoTrack = createSyntheticVideoTrack();
    if (videoTrack) {
      stream.addTrack(videoTrack);
    }
  }

  return { stream, usedSyntheticMedia: true };
}

export async function runLocalPeerConnectionLoopback(
  mode: CallMode,
  cameraEnabled: boolean,
  microphoneEnabled: boolean,
  onSignal?: (signal: MoviePartyCallSignal) => Promise<void> | void,
  abortSignal?: AbortSignal,
): Promise<LocalCallLoopbackResult> {
  const host = createMoviePartyPeerConnection();
  const guest = createMoviePartyPeerConnection();

  if (!host || !guest) {
    return {
      connected: false,
      status: "unavailable",
      localTrackKinds: [],
      remoteTrackKinds: [],
      signals: [],
      usedRealMedia: false,
      errorCode: "MP-CALL-010",
    };
  }

  const signals: MoviePartyCallSignal[] = [];
  const remoteTrackKinds: string[] = [];
  let stream = new MediaStream();
  let usedRealMedia = false;

  const publishSignal = async (signal: MoviePartyCallSignal) => {
    if (abortSignal?.aborted) {
      return;
    }
    signals.push(signal);
    await onSignal?.(signal);
  };

  try {
    if (abortSignal?.aborted || mode === "OFF") {
      return {
        connected: false,
        status: "ended",
        localTrackKinds: [],
        remoteTrackKinds: [],
        signals,
        usedRealMedia: false,
        errorCode: null,
      };
    }

    const media = await acquireRealCallMedia(mode, cameraEnabled, microphoneEnabled);
    stream = media.stream;
    usedRealMedia = media.usedRealMedia;
    const localTrackKinds = stream.getTracks().map((track) => track.kind);
    if (!usedRealMedia) {
      return {
        connected: false,
        status: media.errorCode === "MP-CALL-012" ? "degraded" : "unavailable",
        localTrackKinds,
        remoteTrackKinds,
        signals,
        usedRealMedia,
        errorCode: media.errorCode,
      };
    }

    host.onicecandidate = (event) => {
      const candidate = event.candidate;
      if (candidate && !abortSignal?.aborted) {
        void publishSignal({
          signalType: "ICE",
          data: JSON.stringify(candidate.toJSON()),
        })
          .then(() => guest.addIceCandidate(candidate))
          .catch(() => undefined);
      }
    };
    guest.onicecandidate = (event) => {
      const candidate = event.candidate;
      if (candidate && !abortSignal?.aborted) {
        void publishSignal({
          signalType: "ICE",
          data: JSON.stringify(candidate.toJSON()),
        })
          .then(() => host.addIceCandidate(candidate))
          .catch(() => undefined);
      }
    };
    guest.ontrack = (event) => {
      remoteTrackKinds.push(event.track.kind);
    };

    for (const track of stream.getTracks()) {
      host.addTrack(track, stream);
    }

    const offer = await host.createOffer();
    await host.setLocalDescription(offer);
    await publishSignal({
      signalType: "OFFER",
      data: JSON.stringify(offer),
    });
    await guest.setRemoteDescription(offer);

    const answer = await guest.createAnswer();
    await guest.setLocalDescription(answer);
    await publishSignal({
      signalType: "ANSWER",
      data: JSON.stringify(answer),
    });
    await host.setRemoteDescription(answer);

    await waitForConnected(host, guest, abortSignal);
    await waitForIceGatheringComplete(host, guest, abortSignal);

    const connected =
      host.connectionState === "connected" ||
      guest.connectionState === "connected" ||
      remoteTrackKinds.length > 0;

    return {
      connected,
      status: connected ? "connected" : "connecting",
      localTrackKinds,
      remoteTrackKinds,
      signals,
      usedRealMedia,
      errorCode: connected ? null : "MP-CALL-014",
    };
  } catch {
    return {
      connected: false,
      status: abortSignal?.aborted ? "ended" : "unavailable",
      localTrackKinds: stream.getTracks().map((track) => track.kind),
      remoteTrackKinds,
      signals,
      usedRealMedia,
      errorCode: abortSignal?.aborted ? null : "MP-CALL-015",
    };
  } finally {
    closeLoopback(host, guest, stream);
  }
}

export function applyPrivacyModeToStream(stream: MediaStream): void {
  for (const track of stream.getTracks()) {
    track.enabled = false;
  }
}

export function stopCallStream(stream: MediaStream): void {
  for (const track of stream.getTracks()) {
    track.stop();
  }
}

function createSyntheticAudioTrack(): MediaStreamTrack | null {
  if (typeof AudioContext === "undefined") {
    return null;
  }

  const context = new AudioContext();
  const oscillator = context.createOscillator();
  const destination = context.createMediaStreamDestination();
  oscillator.connect(destination);
  oscillator.start();
  return destination.stream.getAudioTracks()[0] ?? null;
}

function createSyntheticVideoTrack(): MediaStreamTrack | null {
  const canvas = document.createElement("canvas");
  canvas.width = 640;
  canvas.height = 360;
  const context = canvas.getContext("2d");
  if (!context || typeof canvas.captureStream !== "function") {
    return null;
  }

  context.fillStyle = "#111827";
  context.fillRect(0, 0, canvas.width, canvas.height);
  context.fillStyle = "#f8fafc";
  context.font = "24px sans-serif";
  context.fillText("Movie Party call test", 32, 64);
  return canvas.captureStream(15).getVideoTracks()[0] ?? null;
}

/**
 * What a device toggle must do for hardware state to match the UI (F29).
 *
 * `track.enabled = false` mutes a track but leaves the capture device open, so
 * the OS camera/microphone indicator stays lit while the UI says it is off.
 * Both toggles are privacy controls, so turning one off must RELEASE its
 * device, and turning it on must re-acquire it (or re-enable a track that is
 * still live).
 */
/**
 * What a realized (in-use) ICE candidate pair says about the network path.
 *
 * `type` is the local candidate's type — host, srflx or relay — which over a
 * tailnet answers the question the diagnostics panel actually gets asked: did
 * this call connect directly over the Tailscale interface, or through a
 * relay?
 */
export type IcePathSummary = {
  /** Realized local candidate type: "host" | "srflx" | "prflx" | "relay" | "unknown". */
  candidateType: "host" | "srflx" | "prflx" | "relay" | "unknown";
  /** Selected local candidate protocol. */
  protocol: "udp" | "tcp" | "unknown";
  /** Interface address of the selected local candidate (privacy: not logged). */
  localAddress: string | null;
  roundTripTimeMs: number | null;
  /** Packets sent over the realized pair (0 = pair selected but idle). */
  packetsSent: number;
  /** True when the selected local candidate is a loopback/VPN-interface address. */
  isTailscaleInterface: boolean;
};

const TAILSCALE_ADDRESS_PREFIXES = ["100.", "fd7a:115c:a1e0"];

function candidateIsTailscale(address: string | null): boolean {
  if (address === null) {
    return false;
  }
  return TAILSCALE_ADDRESS_PREFIXES.some((prefix) => address.startsWith(prefix));
}

/**
 * Read the realized ICE path from a `getStats()` snapshot.
 *
 * The selected-pair access differs by engine (Chrome exposes
 * `selectedCandidatePairId` on the transport; Safari/Firefox mark
 * `selected: true` on the pair), so both lookups run and a missing pair is an
 * honest `null`-shaped summary, not an error.
 */
export function summarizeIcePath(stats: unknown): IcePathSummary {
  const report = stats as {
    selectedCandidatePairId?: string;
    transports?: unknown[];
  };
  const records = Object.values(
    (typeof report === "object" ? report : {}) as Record<string, unknown>,
  );

  const selectedPairId = report.selectedCandidatePairId;
  const pairRecord = records.find(
    (record) =>
      typeof record === "object" &&
      record !== null &&
      (record as { id?: string }).id === selectedPairId,
  ) as { localCandidateId?: string } | undefined;

  // Firefox/Safari path: the transport marks its selected pair.
  const pair =
    pairRecord ??
    (records.find(
      (record) => typeof record === "object" && record !== null && (record as { type?: string; selected?: boolean }).type === "candidate-pair" && (record as { selected?: boolean }).selected === true,
    ) as { localCandidateId?: string } | undefined);

  if (!pair) {
    return {
      candidateType: "unknown",
      protocol: "unknown",
      localAddress: null,
      roundTripTimeMs: null,
      packetsSent: 0,
      isTailscaleInterface: false,
    };
  }

  const localCandidate = records.find(
    (record) =>
      typeof record === "object" &&
      record !== null &&
      (record as { id?: string }).id === pair.localCandidateId,
  ) as
    | {
        candidateType?: string;
        protocol?: string;
        address?: string;
      }
    | undefined;

  const candidateTypeRaw = localCandidate?.candidateType;
  const candidateType =
    candidateTypeRaw === "host" ||
    candidateTypeRaw === "srflx" ||
    candidateTypeRaw === "prflx" ||
    candidateTypeRaw === "relay"
      ? candidateTypeRaw
      : "unknown";
  const protocolRaw = localCandidate?.protocol;
  const protocol = protocolRaw === "udp" || protocolRaw === "tcp" ? protocolRaw : "unknown";
  const localAddress = typeof localCandidate?.address === "string" ? localCandidate.address : null;

  const statsPair = pair as { currentRoundTripTime?: number; packetsSent?: number };
  return {
    candidateType,
    protocol,
    localAddress,
    roundTripTimeMs:
      typeof statsPair.currentRoundTripTime === "number"
        ? Math.round(statsPair.currentRoundTripTime * 1000)
        : null,
    packetsSent: typeof statsPair.packetsSent === "number" ? statsPair.packetsSent : 0,
    isTailscaleInterface: candidateIsTailscale(localAddress),
  };
}

export type CameraToggleAction = "release" | "enable-existing" | "acquire";

export function cameraToggleAction(
  hasLiveVideoTrack: boolean,
  enabled: boolean,
): CameraToggleAction {
  return deviceToggleAction(hasLiveVideoTrack, enabled);
}

export function microphoneToggleAction(
  hasLiveAudioTrack: boolean,
  enabled: boolean,
): CameraToggleAction {
  return deviceToggleAction(hasLiveAudioTrack, enabled);
}

export type CallMediaAcquisition = {
  stream: MediaStream;
  usedRealMedia: boolean;
  errorCode: string | null;
  /**
   * True when a chosen device was gone and the system default was used
   * instead. The call still works; the picker must say what actually
   * happened rather than showing the vanished device as selected.
   */
  deviceFallback: boolean;
};

export async function acquireRealCallMedia(
  mode: CallMode,
  cameraEnabled: boolean,
  microphoneEnabled: boolean,
  preferences: CallDevicePreferences = DEFAULT_CALL_DEVICE_PREFERENCES,
  explicit?: { signal?: AbortSignal },
): Promise<CallMediaAcquisition> {
  if (mode === "OFF") {
    return { stream: new MediaStream(), usedRealMedia: false, errorCode: null, deviceFallback: false };
  }

  // Acquisition is driven by the MODE (what the wire can carry), not the
  // current enabled state: a VIDEO_VOICE session acquires BOTH track kinds
  // even when the camera starts disabled, because PRD §41 toggles are
  // local track.enabled flips — a camera enabled mid-session must already
  // have a track to enable (re-acquiring would need a renegotiation).
  // The initial enabled state is applied to the acquired tracks below.
  const intent = explicit
    ? { audio: microphoneEnabled, ...(cameraEnabled ? {} : { video: false }) }
    : undefined;
  const constraints = buildCallMediaConstraints(mode, preferences, intent);
  if (explicit?.signal?.aborted || (!constraints.audio && !constraints.video)) {
    return { stream: new MediaStream(), usedRealMedia: false, errorCode: null, deviceFallback: false };
  }
  const devices = typeof navigator !== "undefined" ? navigator.mediaDevices : undefined;
  if (!devices?.getUserMedia) {
    return {
      stream: new MediaStream(),
      usedRealMedia: false,
      errorCode: "MP-CALL-010",
      deviceFallback: false,
    };
  }

  const enableTracks = (stream: MediaStream) => {
    for (const track of stream.getAudioTracks()) {
      track.enabled = microphoneEnabled;
    }
    for (const track of stream.getVideoTracks()) {
      track.enabled = cameraEnabled;
    }
    return stream;
  };

  let deviceFallback = false;
  let stream: MediaStream;
  try {
    stream = await devices.getUserMedia(constraints);
  } catch (error) {
    // A stored deviceId outlives the hardware it names. `exact` is right for
    // the picker's promise, but it must not cost the call: retry once on the
    // system default and report the fallback.
    const name = error instanceof DOMException ? error.name : "";
    const missingDevice = name === "OverconstrainedError" || name === "NotFoundError";
    const hasChosenDevice = preferences.microphoneId !== null || preferences.cameraId !== null;
    if (explicit?.signal?.aborted || !missingDevice || !hasChosenDevice) {
      const errorCode =
        name === "NotAllowedError" || name === "SecurityError" ? "MP-CALL-011" : "MP-CALL-012";
      return { stream: new MediaStream(), usedRealMedia: false, errorCode, deviceFallback: false };
    }
    try {
      stream = await devices.getUserMedia(
        buildCallMediaConstraints(mode, DEFAULT_CALL_DEVICE_PREFERENCES, intent),
      );
      deviceFallback = true;
    } catch (retryError) {
      const retryName = retryError instanceof DOMException ? retryError.name : "";
      const errorCode =
        retryName === "NotAllowedError" || retryName === "SecurityError"
          ? "MP-CALL-011"
          : "MP-CALL-012";
      return { stream: new MediaStream(), usedRealMedia: false, errorCode, deviceFallback: false };
    }
  }

  if (explicit?.signal?.aborted) {
    stopCallStream(stream);
    return { stream: new MediaStream(), usedRealMedia: false, errorCode: null, deviceFallback: false };
  }
  return {
    stream: enableTracks(stream),
    usedRealMedia: true,
    errorCode: null,
    deviceFallback,
  };
}

async function waitForConnected(
  host: RTCPeerConnection,
  guest: RTCPeerConnection,
  abortSignal?: AbortSignal,
): Promise<void> {
  if (host.connectionState === "connected" || guest.connectionState === "connected") {
    return;
  }

  await new Promise<void>((resolve) => {
    let settled = false;
    // eslint-disable-next-line prefer-const -- esbuild rejects uninitialized const
    let check: () => void;
    const cleanup = () => {
      host.removeEventListener("connectionstatechange", check);
      guest.removeEventListener("connectionstatechange", check);
    };
    const done = () => {
      if (settled) {
        return;
      }
      settled = true;
      window.clearTimeout(timeout);
      cleanup();
      resolve();
    };
    const timeout = window.setTimeout(done, 2_000);
    check = () => {
      if (
        abortSignal?.aborted ||
        host.connectionState === "connected" ||
        guest.connectionState === "connected"
      ) {
        done();
      }
    };
    host.addEventListener("connectionstatechange", check, { once: false });
    guest.addEventListener("connectionstatechange", check, { once: false });
  });
}

async function waitForIceGatheringComplete(
  host: RTCPeerConnection,
  guest: RTCPeerConnection,
  abortSignal?: AbortSignal,
): Promise<void> {
  await Promise.all([
    waitForIceComplete(host, abortSignal),
    waitForIceComplete(guest, abortSignal),
  ]);
}

async function waitForIceComplete(
  connection: RTCPeerConnection,
  abortSignal?: AbortSignal,
): Promise<void> {
  if (connection.iceGatheringState === "complete") {
    return;
  }

  await new Promise<void>((resolve) => {
    let settled = false;
    // eslint-disable-next-line prefer-const -- esbuild rejects uninitialized const
    let check: () => void;
    const cleanup = () => {
      connection.removeEventListener("icegatheringstatechange", check);
    };
    const done = () => {
      if (settled) {
        return;
      }
      settled = true;
      window.clearTimeout(timeout);
      cleanup();
      resolve();
    };
    const timeout = window.setTimeout(done, 1_000);
    check = () => {
      if (abortSignal?.aborted || connection.iceGatheringState === "complete") {
        done();
      }
    };
    connection.addEventListener("icegatheringstatechange", check, { once: false });
  });
}

function closeLoopback(
  host: RTCPeerConnection,
  guest: RTCPeerConnection,
  stream: MediaStream,
): void {
  host.onicecandidate = null;
  guest.onicecandidate = null;
  guest.ontrack = null;
  stopCallStream(stream);
  host.close();
  guest.close();
}

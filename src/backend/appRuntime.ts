import { invoke } from "@tauri-apps/api/core";
import { listen, type UnlistenFn } from "@tauri-apps/api/event";
import type { CallMode } from "../call/webrtc";

export type BackendFailureKind = "backend failure" | "network failure" | "invalid state";

export class BackendCommandError extends Error {
  readonly command: string;
  readonly code: string;
  readonly kind: BackendFailureKind;

  constructor(command: string, detail: string) {
    const sanitized = sanitizeErrorDetail(detail);
    const code = extractErrorCode(sanitized);
    super(`${command} failed: ${sanitized}`);
    this.name = "BackendCommandError";
    this.command = command;
    this.code = code;
    this.kind = classifyFailure(code);
  }
}

export type ParticipantSnapshot = {
  id: string;
  displayName: string;
  role: string;
  connected: boolean;
  mediaReady: boolean;
  cameraEnabled: boolean;
  microphoneEnabled: boolean;
  bufferAheadMs: number;
};

export type MediaManifest = {
  mediaId: string;
  filename: string;
  fileSize: number;
  container: string | null;
  fullHash: string;
  chunkSize: number;
  chunkCount: number;
};

export type TransferProgress = {
  mediaId: string;
  bytesAvailable: number;
  bytesTotal: number;
  bufferAheadMs: number;
  goodputBps: number;
};

export type ProviderMode = "PROVIDER_SYNC" | "PROVIDER_SHARED";

export type ProviderReadiness =
  | "NOT_STARTED"
  | "LAUNCHING"
  | "LOGIN_REQUIRED"
  | "READY"
  | "NAVIGATING"
  | "PLAYBACK_READY"
  | "UNAVAILABLE"
  | "ERROR";

export type ProviderSupportLevel = "SUPPORTED" | "PARTIAL" | "UNAVAILABLE";

export type ProviderTitleResolution = "DIRECT_URL" | "PROVIDER_SEARCH" | "EXTERNAL_TITLE_OR_HOME";

/** M6A: one media element as the generic page reported it (no URLs, facts only). */
export type GenericMediaCandidate = {
  token: string;
  kind: string;
  visible: boolean;
  inViewport: boolean;
  area: number;
  playing: boolean;
  paused: boolean;
  ended: boolean;
  muted: boolean;
  looped: boolean;
  volume: number;
  readyState: number;
  durationFinite: boolean;
  hasSource: boolean;
};

export type GenericMediaCapabilities = {
  playPause: boolean;
  seekable: boolean;
  setRate: boolean;
  durationFinite: boolean;
  buffered: boolean;
};

export type GenericMediaPhase = "SEARCHING" | "READY" | "AMBIGUOUS" | "EMPTY" | "UNAVAILABLE";

/** M18A: the six compatibility verdicts the guest may reach. */
export type GenericSourceCompatibility =
  | "verified"
  | "metadataMatchNeedsConfirmation"
  | "mismatch"
  | "liveUnseekable"
  | "missingPlayer"
  | "unsupportedControl";

/** M18A: where the guest is in the negotiated source lifecycle. */
export type GenericSourcePhase =
  | "idle"
  | "offered"
  | "opened"
  | "comparing"
  | "needsConfirmation"
  | "ready"
  | "limited"
  | "mismatch"
  | "unavailable";

export type GenericTimeline =
  "comparable" | "unverifiable" | { differs: { hostMs: number; guestMs: number } };

export type GenericWebsiteSupport =
  "directMedia" | "nativeHls" | "hlsUnsupported" | "playerUnsupported";

/** M18A: the versioned descriptor a host publishes for its generic page. */
export type GenericSourceDescriptor = {
  version: number;
  roomId: string;
  destination: {
    scheme: string;
    host: string;
    port?: number | null;
    pathDigest: string;
    /**
     * M18A follow-up: the page's own address, present only when handing it to
     * another participant leaks nothing. Absent means the guest opens the page
     * itself and supplies its own address.
     */
    shareable?: string | null;
  };
  generation: number;
  fingerprint?: string | null;
  title?: string | null;
  durationMs?: number | null;
  live: boolean;
  capabilities: GenericMediaCapabilities;
  player?: { hasSource: boolean } | null;
  manualSync: boolean;
};

export type GenericSourceNegotiation = {
  phase: GenericSourcePhase;
  generation: number;
  compatibility?: GenericSourceCompatibility | null;
  timeline?: GenericTimeline | null;
  automatic?: "full" | "limited" | null;
  missingOperations: string[];
  destination?: string | null;
  title?: string | null;
  needsReinspection: boolean;
  code?: string | null;
  message?: string | null;
};

/** M6A: what the runtime knows about a GENERIC_LINK room's page media. */
export type GenericRoomMedia = {
  phase: GenericMediaPhase;
  message: string | null;
  documents: number;
  candidates: GenericMediaCandidate[];
  selected: string | null;
  capabilities: GenericMediaCapabilities | null;
  source?: GenericSourceDescriptor | null;
  negotiation?: GenericSourceNegotiation | null;
  website?: GenericWebsiteSupport | null;
};

export type TailscaleState =
  | "NOT_INSTALLED"
  | "DAEMON_UNAVAILABLE"
  | "NEEDS_LOGIN"
  | "STOPPED"
  | "NO_USABLE_ADDRESS"
  | "READY";

export type TailscaleReadiness = {
  state: TailscaleState;
  code: string | null;
  ip: string | null;
  deviceName: string | null;
  message: string;
};

export type ProviderActionEvidence = "LIVE_VERIFIED" | "AUTOMATED_ONLY" | "UNVERIFIED";

export type ProviderAction = {
  operation: string;
  evidence: ProviderActionEvidence;
  note: string;
};

export type ProviderCapability = {
  id: string;
  displayName: string;
  supportLevel: ProviderSupportLevel;
  titleResolution: ProviderTitleResolution;
  playbackMethod: "YOUTUBE_EMBED" | "EXTERNAL_ONLY";
  /** Only a verified service connection is considered for discovery ordering. */
  connectionState?: "CONNECTED" | "UNLINKED" | "UNKNOWN";
  syncAvailable: boolean;
  sharedAvailable: boolean;
  sharedReason: string;
  verification:
    | "LIVE_VERIFIED_MACOS_PARTIAL"
    | "NOT_LIVE_VERIFIED"
    | "EXTERNAL_VERIFICATION_PENDING"
    | "VERIFIED";
  actions: ProviderAction[];
};

export type PartyCapacity = {
  guests: number;
  perGuestBps: number;
  uplinkBps: number;
  measured: boolean;
  source: "measured" | "hostConfigured" | "conservativeDefault";
  /** How old the measurement is, ms, when it came from real traffic. */
  measuredAgeMs: number | null;
  seatCeiling: number;
};

export type ExactProgress = { totalBytes: number; verifiedBytes: number; estimatedSeconds: number; measuredBytesPerSecond: number; elapsedMs: number; playlistIndex?: [number, number] };
export type AppSnapshot = {
  readyVote?: string;
  /** Process-lifetime ordering stamp assigned while reading the authoritative runtime. */
  revision: number;
  /** Identifies a particular room lifecycle even when rejoining the same room. */
  sessionGeneration: number;
  youtube?: import("../youtube/types").YoutubeSnapshot | null;
  screen: string;
  room: {
    roomId: string | null;
    /** True while an authenticated party exists, even if its film ended. */
    active?: boolean;
    inviteCode: string | null;
    role: string;
    state: string;
    hostOnlyControls: boolean;
    sharedControls: boolean;
    strictSync: boolean;
    /** M13/M19B: how many guests this host can carry, and why. */
    partyCapacity?: PartyCapacity | null;
  };
  participants: ParticipantSnapshot[];
  media: MediaManifest | null;
  directVideo?: { mediaId: string; title: string; durationMs: number; ready: boolean; checking: boolean; checkId?: string; progress?: ExactProgress } | null;
  directVerification?: ExactProgress;
  transfer: TransferProgress | null;
  buffer: {
    guestBufferAheadMs: number;
    percent: number;
    bufferingParticipant: string | null;
    /** M19B: every member short of buffer, in roster order (display names). */
    bufferingParticipants?: string[];
    /** M19B: the same members by device id and in the same order; absent on an
     *  older snapshot, when only the names above are available. */
    bufferingParticipantIds?: string[];
  };
  sync: {
    roomState: string;
    strictSyncPaused: boolean;
    positionMs: number;
    /** M2B diagnostics: last drift estimate (ms; positive = ahead of host). */
    estimatedDriftMs: number;
    /** M2B diagnostics: clock calibration has converged against the host. */
    clockCalibrated: boolean;
    /** M2B diagnostics: drift corrections applied this session. */
    correctionCount: number;
    /** M2B diagnostics: newest-last bounded ring of applied corrections. */
    recentCorrections: Array<{
      atHostMonoUs: number;
      driftMs: number;
      action: string;
      targetPositionMs: number;
      rateMilli: number;
    }>;
    /** §25: backend-scheduled operation; the countdown animates from it. */
    pendingOperation: {
      kind: string;
      targetPositionMs: number;
      executeAtHostMonoUs: number;
      executeAtWallMs: number;
      committed?: boolean;
    } | null;
  };
  network: {
    transport: string;
    path: string;
    goodputBps: number;
    rttMs: number | null;
    connected: boolean;
  };
  call: {
    mode: CallMode;
    captureRevision?: number;
    status: "connecting" | "connected" | "degraded" | "reconnecting" | "unavailable" | "ended";
    connected: boolean;
    camera: {
      enabled: boolean;
      tier: "A" | "B" | "C" | "D";
      width: number;
      height: number;
      fps: number;
      targetBitrateBps: number;
    };
    microphone: {
      enabled: boolean;
    };
    /** Once-per-event camera degradation notice (PRD §41). */
    cameraNotice: string | null;
    /** M8A: movie-volume ducking while a conversation is audible. */
    ducking?: {
      enabled: boolean;
      active: boolean;
      supported: boolean;
    };
  };
  callSignals: Array<{
    sequence?: number;
    signalType: string;
    data: string;
    /** M19C: the member that produced it; SDP is applied only to this pair. */
    fromDeviceId?: string;
    /** M19C: the member it is for; absent on the two-person wire shape. */
    toDeviceId?: string | null;
    createdHostTimeUs: number;
  }>;
  providerContent?: {
    /** Fixed read-only native labels; not an action or grant. */
    evidence?: ReadonlyArray<readonly [string, string, string]>;
    gestureRequired?: boolean;
    browserOpenAvailable?: boolean;
    playbackPhase?: "VERIFYING" | "APPLIED" | "FAILED" | null;
    selection: {
      version: number;
      provider: string;
      content_id: string;
      canonical_url: string;
      title: string;
      state_epoch: string;
      host_sequence: number;
      content_revision: number;
    } | null;
    localState:
      "UNSELECTED" | "OPENING" | "CONTENT_CONFIRMED" | "PLAYBACK_READY" | "ERROR" | "AUTH_REQUIRED";
    peerState:
      "UNSELECTED" | "OPENING" | "CONTENT_CONFIRMED" | "PLAYBACK_READY" | "ERROR" | "AUTH_REQUIRED";
  } | null;
  provider: {
    mode: string;
    providerId: string | null;
    url: string | null;
    state: string;
    readiness: ProviderReadiness;
    /** M5B: labeled limited mode — position reported, provider never commanded. */
    manualSync: boolean;
    /** M6A: present only in GENERIC_LINK rooms. */
    genericMedia?: GenericRoomMedia | null;
  };
  chat: Array<{
    id: string;
    sender: string;
    body: string;
    createdHostTimeUs: number;
  }>;
  /** M9B: the shared watchlist (live entries, highest priority first). */
  /** Changes only after a durable watchlist operation, including overflow. */
  watchlistRevision?: number;
  watchlistSyncNotice?: string | null;
  watchlist: Array<{
    entryId: string;
    title: string;
    year: number | null;
    tmdbId: number | null;
    posterPath: string | null;
    sourceKind: string;
    mediaId: string | null;
    priority: number;
    watched: boolean;
    addedByDeviceId: string;
    addedByName: string;
    createdAtMs: number;
    updatedAtMs: number;
    updatedByDeviceId: string;
    deleted: boolean;
  }>;
  reactions: Array<{
    id: string;
    sender: string;
    reaction: string;
    createdHostTimeUs: number;
  }>;
  ghostMode: boolean;
  privacyMode: boolean;
  lastRecovery: {
    event: RuntimeFailureEvent;
    action: string;
    pausesPlaybackForBoth: boolean;
    requiresUserAction: boolean;
  } | null;
  error: string | null;
  player: {
    state: string;
    positionMs: number;
    durationMs: number | null;
    volume: number;
    playbackRate: number;
    bufferedAheadMs: number | null;
    errorMessage: string | null;
    presentation: {
      mode: "EMBEDDED_NATIVE" | "EXTERNAL_NATIVE_WINDOW" | "UNAVAILABLE";
      platform: string;
      bridge: string;
      resizeManaged: boolean;
      ipcManaged: boolean;
      lifecycleManaged: boolean;
      message: string;
    };
  };
  /** M17A: the track list libmpv last reported, including runtime-added
   * subtitle files. Null until a local movie loads. */
  playerTracks?: PlaybackTracks | null;
  /** M17A: short commit SHA this binary was built from ("unknown" outside git). */
  buildSha?: string;
  /**
   * M3A: normalized playback contract view (see
   * docs/architecture/adr/ADR-0006-unified-playback-engine.md). Today it is a
   * read-only projection of the room/player state; M3B/C feed it from the
   * Rust PlaybackSession.
   */
  playback: {
    adapter:
      | "nativeLibmpv"
      | "youtubeEmbed"
      | "managedChromium"
      | "companionBrowser"
      | "genericWeb"
      | "safariCompanion";
    lifecycle:
      | "idle"
      | "loading"
      | "preparing"
      | "ready"
      | "playing"
      | "paused"
      | "buffering"
      | "seeking"
      | "ended"
      | "disconnected"
      | "failed";
    media: string | null;
    positionMs: number;
    durationMs: number | null;
    playbackRate: number;
    capabilities: string[];
    error: string | null;
    /** M3C: what this adapter cannot do for sync (null = rate + seek). */
    limitation: string | null;
  };
  /** §56: schedule awaiting the guest's explicit accept/decline. */
  pendingGuestSchedule: {
    scheduleId: string;
    revision?: number;
    mediaId: string;
    scheduledStartUtcMs: number;
  } | null;
  /** §52: post-party retention question for a guest's transferred movie. */
  retentionPrompt: {
    mediaId: string;
    filename: string;
  } | null;
};

export type RuntimeFailureEvent =
  | "CHROME_CRASH"
  | "HOST_CRASH"
  | "GUEST_CRASH"
  | "TRANSFER_INTERRUPTED"
  | "TRANSFER_RESUMED"
  | "TAILSCALE_DISCONNECT"
  | "TAILSCALE_RECONNECT"
  | "NETWORK_CHANGE"
  | "WIFI_DISCONNECT"
  | "SLEEP_WAKE"
  | "PROVIDER_LOGOUT"
  | "PROVIDER_PAGE_CLOSED"
  | "PLAYER_FAILURE"
  | "CACHE_CORRUPTION"
  | "MISSING_LOCAL_FILE";

export async function getAppSnapshot(): Promise<AppSnapshot> {
  return invokeSnapshot("get_app_snapshot");
}

export async function getTailscaleReadiness(): Promise<TailscaleReadiness> {
  try {
    return await invoke<TailscaleReadiness>("get_tailscale_readiness");
  } catch {
    return {
      state: "DAEMON_UNAVAILABLE",
      code: "MP-NET-TS-003",
      ip: null,
      deviceName: null,
      message: "Tailscale status could not be checked. Make sure its service is running.",
    };
  }
}

export type TailscaleSetupAction = "INSTALL" | "OPEN_APP" | "PARTNER_HELP";

// ── Friends (saved movie partners) ────────────────────────────────────────

/** A selectable tailnet peer from `tailscale status`. */
export type FriendCandidate = {
  /** Full MagicDNS name — the stable identity key. */
  peerKey: string;
  displayName: string;
  ip: string | null;
  online: boolean;
  /** direct | peerRelay | derpRelay | unknown | offline */
  path: string;
};

/** A saved friend with its cached connection verification. */
export type StoredFriend = {
  peerKey: string;
  displayName: string;
  ip: string | null;
  addedAtMs: number;
  lastVerifiedAtMs: number | null;
  lastPath: string | null;
  lastLatencyMs: number | null;
  /**
   * Persisted stage of the Tailscale friend architecture:
   * INVITED (accepted from a link, device not yet in this tailnet) →
   * TAILSCALE_JOINED (the friend's device joined with their own
   * Tailscale identity and appears in the live status) →
   * MOVIE_PARTY_VERIFIED (a real tailscale ping answered).
   * ONLINE/OFFLINE is derived live, never persisted.
   */
  connectionState: FriendConnectionState;
};

/** The persisted friend-flow states (see StoredFriend.connectionState). */
export type FriendConnectionState = "INVITED" | "TAILSCALE_JOINED" | "MOVIE_PARTY_VERIFIED";

/** Result of a real `tailscale ping` verification through the tunnel. */
export type PeerConnectionProbe = {
  reachable: boolean;
  path: string | null;
  latencyMs: number | null;
  message: string;
};

/** tailnet_peers payload. */
export type TailnetPeersView = {
  candidates: FriendCandidate[];
  saved: StoredFriend[];
};

/** Candidate → friend shape (display copy for the UI).
 *
 * The friend architecture's explicit states:
 *   INVITED → TAILSCALE_PENDING → TAILSCALE_JOINED →
 *   MOVIE_PARTY_VERIFIED → ONLINE/OFFLINE.
 *
 * INVITED/TAILSCALE_PENDING/TAILSCALE_JOINED/MOVIE_PARTY_VERIFIED are
 * persisted stages of the invitation flow; ONLINE/OFFLINE is a live
 * observation derived from the current tailnet status. TAILSCALE_PENDING
 * is the transient reading of INVITED (the friend's device hasn't been
 * observed in the tailnet yet), surfaced as its own label so the UI can
 * show "waiting for their device to join" rather than a flat offline.
 */
export type FriendFlowStatus =
  "INVITED" | "TAILSCALE_PENDING" | "MOVIE_PARTY_VERIFIED" | "ONLINE" | "OFFLINE";

export function friendStatusFor(
  friend: StoredFriend,
  candidateOnline: boolean | undefined,
): FriendFlowStatus {
  // Verification is sticky: a real ping through the tunnel outranks a
  // momentary offline reading of the peer table.
  if (friend.lastVerifiedAtMs != null) return "MOVIE_PARTY_VERIFIED";
  // INVITED friends show the pending state until the tailnet observes
  // their device (they must join through Tailscale's external-user
  // invitation with their own identity — never via an auth key in the
  // invite link).
  if (friend.connectionState === "INVITED") return "TAILSCALE_PENDING";
  if (candidateOnline != null) return candidateOnline ? "ONLINE" : "OFFLINE";
  return "OFFLINE";
}

/**
 * Whether the live tailnet status currently observes a saved friend (F22).
 *
 * `undefined` means the peer was not present in this tailnet reading — a real
 * answer, not a missing one — and `friendStatusFor` renders it as OFFLINE.
 * That keeps the contract honest in both directions: a joined friend is no
 * longer stuck permanently Offline when the app genuinely knows they are
 * online, and nothing fabricates ONLINE when they are absent.
 *
 * Callers used to pass a hard-coded `undefined`, which made ONLINE
 * unreachable and left every joined friend reading "Offline" forever.
 */
export function candidateOnlineFor(
  friend: StoredFriend,
  view: TailnetPeersView | null,
): boolean | undefined {
  if (view == null) {
    return undefined;
  }
  const candidate = view.candidates.find((entry) => entry.peerKey === friend.peerKey);
  return candidate?.online;
}

/** Human copy for a friend's connection state. */
export function friendStatusCopy(friend: StoredFriend, status: FriendFlowStatus): string {
  if (status === "MOVIE_PARTY_VERIFIED") {
    const via = friend.lastPath ? ` · ${summarizePath(friend.lastPath)}` : "";
    const ms = friend.lastLatencyMs != null ? ` · ${String(friend.lastLatencyMs)} ms` : "";
    return `Connection verified${via}${ms}`;
  }
  if (status === "TAILSCALE_PENDING") {
    return "No signed confirmation from their device yet. Either they haven't accepted, or their device still needs to join your Tailscale network (separate step).";
  }
  if (status === "ONLINE") return "Online — not verified yet";
  return "Offline";
}

/** "direct/ipv4 192.168.1.5:41641" → "direct"; "relay \"derp-3\"" → "relay". */
export function summarizePath(path: string): string {
  const head = path.split(/[\/ ]/)[0] ?? path;
  return head === "relay-late" ? "relay" : head;
}

export async function tailnetPeers(): Promise<TailnetPeersView | null> {
  try {
    return await invoke<TailnetPeersView>("tailnet_peers");
  } catch {
    return null;
  }
}

export async function tailnetPeersOrThrow(): Promise<TailnetPeersView> {
  return invoke<TailnetPeersView>("tailnet_peers");
}

/** Refresh saved friends against the live tailnet status: INVITED
 * friends whose device has since joined the tailnet are promoted to
 * TAILSCALE_JOINED; MOVIE_PARTY_VERIFIED is never demoted. */
export async function refreshFriendStates(): Promise<StoredFriend[]> {
  return invoke<StoredFriend[]>("refresh_friend_states");
}
/** Rename a saved friend — friendly names instead of tailnet jargon. */
export async function renameFriend(peerKey: string, displayName: string): Promise<StoredFriend> {
  return invoke<StoredFriend>("rename_friend", { peerKey, displayName });
}

export async function removeFriend(peerKey: string): Promise<void> {
  await invoke("remove_friend", { peerKey });
}

export async function listFriends(): Promise<StoredFriend[]> {
  return invoke<StoredFriend[]>("list_friends");
}

export async function verifyFriend(
  peerKey: string,
): Promise<{ friend: StoredFriend; probe: PeerConnectionProbe }> {
  return invoke<{ friend: StoredFriend; probe: PeerConnectionProbe }>("verify_friend", {
    peerKey,
  });
}

// Stable order preserves the existing priority when a diagnostic contains multiple codes.
const friendErrorMessages: ReadonlyArray<readonly [string, ReadonlyArray<readonly [string, string]>]> = [
  ["MP-NET-TS-", [
    ["001", "Tailscale isn't installed on this device. Install it, then check again."],
    ["003", "Tailscale isn't responding right now. Open the Tailscale app, then check again."],
    ["004", "That device has no usable Tailscale address."],
    ["007", "No answer through the tunnel. Ask your friend to turn on their device and Tailscale, then verify again."],
    ["008", "That device isn't in your Tailscale network. Ask them to join your tailnet, then check again."],
  ]],
  ["MP-STORE-", [
    ["001", "Movie Party couldn't save that on this device."],
  ]],
  ["MP-FRIEND-", [
    ["001", "That friend link or name isn't valid — check it and try again."],
    ["002", "That invitation is from an older Movie Party and carries no signature. Ask them for a new one."],
    ["003", "That invitation's signature doesn't check out, so it was refused. Ask them for a new link."],
    ["004", "That invitation has expired. Ask them for a new one."],
    ["005", "That invitation was already used or has been revoked. Ask them for a new one."],
    ["006", "That invitation is missing part of what it needs to be checked. Ask them to send it again."],
    ["008", "You blocked this identity. Unblock them from the list before accepting anything from them."],
    ["009", "You cannot accept your own invitation or a link addressed to another device."],
    ["010", "That invitation's display name isn't usable. Ask them to set a different name and resend."],
    ["011", "The acceptance that arrived wasn't signed by the device it claims to be, so it was refused."],
    ["012", "The answer wasn't signed by the device that issued the link, so it was refused."],
    ["013", "That answer was signed for a different invitation, so it was refused. Ask them for a new link."],
    ["014", "They revoked that link, so it can no longer make a friendship. Ask them for a new one."],
    ["015", "They couldn't be reached to confirm. Check that their device is on and in your Tailscale network, then retry."],
    ["016", "That device is already linked to a different friend on their side. One device, one identity — ask them for a new link after they clear the old one."],
    ["017", "Movie Party couldn't read the exchange with that device. Try again, then ask them for a new link."],
    ["018", "That invitation expired before it could be confirmed. Ask them for a new one."],
    ["019", "That acceptance was addressed to another device, so it was refused."],
  ]],
];

/** Human copy for a friend-flow error (stable MP codes → honest text). */
export function friendErrorCopy(error: unknown, fallback: string): string {
  const detail =
    typeof error === "string" ? error : error instanceof Error ? error.message : String(error);
  for (const [prefix, messages] of friendErrorMessages) {
    for (const [code, message] of messages) if (detail.includes(prefix + code)) return message;
  }
  return fallback;
}

/** Returns `null` on success or a user-readable failure message. */
export async function openTailscaleSetup(action: TailscaleSetupAction): Promise<string | null> {
  try {
    await invoke("open_tailscale_setup", { action });
    return null;
  } catch (error) {
    console.error("open_tailscale_setup failed", error);
    return tailscaleSetupOpenErrorMessage(error);
  }
}

export function tailscaleSetupOpenErrorMessage(error: unknown): string {
  const detail =
    typeof error === "string"
      ? error
      : error instanceof Error
        ? error.message
        : safeStringify(error);
  const sanitized = sanitizeErrorDetail(detail);
  const code = extractErrorCode(sanitized);

  if (code === "MP-NET-TS-001") {
    return "Movie Party could not find the Tailscale app on this device. Install Tailscale, then check again.";
  }
  if (code === "MP-NET-TS-003") {
    return "Movie Party could not open the Tailscale app. Open it from your Applications folder, then check again.";
  }
  return "Movie Party could not open Tailscale setup. If Tailscale is installed, open it yourself, then check again.";
}

export async function showHome(): Promise<AppSnapshot> {
  return invokeSnapshot("show_home");
}

export async function showJoinParty(): Promise<AppSnapshot> {
  return invokeSnapshot("show_join_party");
}

export async function requestEndParty(): Promise<AppSnapshot> {
  return invokeSnapshot("request_end_party");
}

export async function createLocalParty(
  mediaPath: string | null,
  /**
   * Provider flow only: keep the already-open managed browser alive across room
   * creation, because it is attached to the new room immediately afterwards.
   * Without this the browser is torn down here and `launch_provider` can no
   * longer find it (the "Create party does nothing" defect).
   */
  keepProviderSession = false,
  /** M9B: when resuming, reopen the movie at this position instead of 0. */
  startPositionMs?: number | null,
): Promise<AppSnapshot> {
  const startPosition =
    typeof startPositionMs === "number" && startPositionMs > 0 ? Math.round(startPositionMs) : null;
  return invokeSnapshot("create_local_party", {
    mediaPath: mediaPath && mediaPath.trim().length > 0 ? mediaPath : null,
    keepProviderSession,
    // Only present when resuming: the ordinary room payload stays exactly
    // what older builds send, and the command treats an absent value as 0.
    ...(startPosition != null ? { startPositionMs: startPosition } : {}),
  });
}

export type PartyCreationSource =
  | { source: "local"; mediaPath: string; startPositionMs?: number }
  | { source: "localResume"; sessionId: string }
  | { source: "provider"; providerId: string; url: string; selectionKey: string; resumeId?: string }
  | { source: "link"; url: string; resumeId?: string }
  | { source: "youtube"; url: string }
  | { source: "manualWebsite" };

export const createOwnedParty = (requestId: string, request: PartyCreationSource) =>
  invokeSnapshot("create_owned_party", { requestId, request });
export const supplyDirectVideo = (url: string, manual: boolean, scope: import("../providers/pasteLink").RoomLinkScope) =>
  invokeSnapshot(manual ? "open_manual_website" : "supply_direct_video", { url, scope });
export const cancelDirectCheck = (checkId: string) => invokeSnapshot("cancel_direct_check", { checkId });
export const completeOwnedParty = (requestId: string) =>
  invokeSnapshot("complete_owned_party", { requestId });
export const cancelOwnedParty = (requestId: string) =>
  invoke("cancel_owned_party", { requestId });
export const retryGuestMovie = () => invokeSnapshot("retry_guest_canonical_media", {});


export async function pickMediaFile(): Promise<string | null> {
  try {
    return await invoke<string>("pick_media_file");
  } catch {
    return null;
  }
}

export async function getProviderCapabilities(): Promise<ProviderCapability[]> {
  return invokeRawFallback<ProviderCapability[]>("get_provider_capabilities", []);
}

export async function launchProvider(
  providerId: string,
  url: string,
  mode: ProviderMode,
  selectionKey?: string,
): Promise<AppSnapshot> {
  return invokeSnapshot("launch_provider", { providerId, url, mode, selectionKey });
}

export type ProviderDestination = { title?: string; directUrl?: string };
export type ProviderResume = { sessionId: string; providerId: string; url: string; title: string; positionMs: number; durationMs: number | null };
export function openSavedProviderSite(sessionId: string): Promise<void> {
  return invoke("open_saved_provider_site", { sessionId });
}

type ManualProviderStep = { kind: "discovery"; provider: string; title?: string }
  | { kind: "saved"; session: string } | { kind: "return"; ticket: string };
export function manualProviderHandoff(step: ManualProviderStep): Promise<string | null> {
  return invoke("manual_provider_handoff", { step });
}

/** Ordinary websites have no verified account or title-access callback.
 * The typed local continuation is separate from both account and room state.
 */
export type ManualProviderConnectionStep = ManualProviderStep
  | { kind: "status"; ticket: string } | { kind: "cancel"; ticket: string };
export type ManualProviderConnectionPending = {
  phase: "websiteSessionUnverified"; accountStatus: "unverified"; titleReady: false;
  ticket: string; remainingMs: number;
};
export type ManualProviderConnectionView = ManualProviderConnectionPending
  | { phase: "manualReturnConfirmed"; accountStatus: "unverified"; titleReady: false; ticket: null; remainingMs: null }
  | { phase: "cancelled" | "expired" | "unavailable"; accountStatus: "unavailable"; titleReady: false; ticket: null; remainingMs: null };

function checkedManualConnection(raw: unknown, step: ManualProviderConnectionStep): ManualProviderConnectionView {
  if (!raw || typeof raw !== "object") throw Error("Invalid local website step.");
  const v = raw as Record<string, unknown>;
  if (Object.keys(v).sort().join(",") !== "accountStatus,phase,remainingMs,ticket,titleReady" || v.titleReady !== false)
    throw Error("Invalid local website authority.");
  if (v.phase === "websiteSessionUnverified" && (step.kind === "discovery" || step.kind === "saved" || step.kind === "status")
    && v.accountStatus === "unverified" && typeof v.ticket === "string" && v.ticket.length > 0 && v.ticket.length <= 128
    && !/[\x00-\x1f\x7f]/.test(v.ticket) && (step.kind !== "status" || v.ticket === step.ticket)
    && typeof v.remainingMs === "number" && Number.isInteger(v.remainingMs) && v.remainingMs > 0 && v.remainingMs <= 600_000) {
    return { phase: v.phase, accountStatus: v.accountStatus, titleReady: false, ticket: v.ticket, remainingMs: v.remainingMs };
  }
  if (v.phase === "manualReturnConfirmed" && step.kind === "return" && v.accountStatus === "unverified" && v.ticket === null && v.remainingMs === null)
    return { phase: v.phase, accountStatus: v.accountStatus, titleReady: false, ticket: null, remainingMs: null };
  if ((v.phase === "cancelled" || v.phase === "expired" || v.phase === "unavailable") && v.accountStatus === "unavailable" && v.ticket === null && v.remainingMs === null)
    return { phase: v.phase, accountStatus: v.accountStatus, titleReady: false, ticket: null, remainingMs: null };
  throw Error("Invalid local website step.");
}
export async function manualProviderConnection(step: ManualProviderConnectionStep): Promise<ManualProviderConnectionView> {
  return checkedManualConnection(await invoke<unknown>("manual_provider_connection", { step }), step);
}

export function getProviderResume(sessionId: string): Promise<ProviderResume> {
  return invoke<ProviderResume>("provider_resume_candidate", { sessionId });
}
export function createPreparedProviderParty(
  providerId: string, url: string, selectionKey: string, resumeId?: string,
): Promise<AppSnapshot> {
  return invokeSnapshot("create_prepared_provider_party", { providerId, url, selectionKey, resumeId });
}
export async function openProviderBrowser(providerId: string, destination?: ProviderDestination): Promise<AppSnapshot> {
  return invokeSnapshot("open_provider_browser", { providerId, ...destination });
}

export function openOfficialProviderSite(providerId: string, videoUrl?: string, discovery?: true): Promise<void> {
  return invoke("open_official_provider_site", { providerId, videoUrl, discovery });
}

export async function checkProviderStatus(providerId: string): Promise<AppSnapshot> {
  return invokeSnapshot("check_provider_status", { providerId });
}

export async function resetProviderSession(
  providerId: string,
  confirmed: boolean,
): Promise<AppSnapshot> {
  return invokeSnapshot("reset_provider_session", { providerId, confirmed });
}

export function providerSessionErrorMessage(error: unknown): string | null {
  if (!(error instanceof BackendCommandError)) return null;
  switch (error.code) {
    case "MP-PROVIDER-004":
      // Older native builds emit the same public reason without the marker.
      return error.message.includes("BROWSER_ONLY") || error.message.includes("browser only")
        ? "This service plays in your browser. Start a manual website room."
        : "Check the title and player. Sign in on the service only if asked.";
    case "MP-PROVIDER-001":
      return "Install Google Chrome, then open the provider again. Saved provider sessions are kept.";
    case "MP-PROVIDER-003":
      return "The managed browser did not respond. Close its Movie Party window, then open the provider again.";
    case "MP-PROVIDER-005":
      return "This provider profile is still in use. Close its Movie Party browser window and retry. Your ordinary Chrome can stay open.";
    case "MP-PROVIDER-006":
      return "Movie Party could not use its saved browser data. Check app-data permissions, or use Reset provider session in Settings if the data is corrupt. Sign-ins are never removed automatically.";
    case "MP-PROVIDER-007":
      return "Confirm Reset provider session before removing its saved sign-in.";
    default:
      return null;
  }
}

export async function navigateProviderTitle(
  providerId: string,
  title: string,
): Promise<AppSnapshot> {
  return invokeSnapshot("navigate_provider_title", {
    providerId,
    title,
  });
}

export async function launchGenericLink(url: string): Promise<AppSnapshot> {
  return invokeSnapshot("launch_generic_link", { url });
}

/** M6A: ask the launched page which media elements it exposes. */
export async function discoverGenericMedia(): Promise<AppSnapshot> {
  return invokeSnapshot("discover_generic_media", {});
}

/** M6A: commit one discovered element as the room's player. */
export async function selectGenericMedia(token: string): Promise<AppSnapshot> {
  return invokeSnapshot("select_generic_media", { token });
}

/** M18A: how the guest agreed to reach the host's page. */
export type GenericOpenIntent = "shared" | "local";

/**
 * M18A: the guest explicitly agrees to open the host's page.
 *
 * `shared` opens the address the host was able to share; `local` covers a page
 * the guest already has open. Nothing on the guest's browser is driven before
 * this call returns.
 */
export async function approveGenericSource(
  generation: number,
  intent: GenericOpenIntent,
): Promise<AppSnapshot> {
  return invokeSnapshot("approve_generic_source", { generation, intent });
}

/**
 * M18A: the guest opens a page using an address supplied on this device.
 *
 * The address is validated on the guest's machine and never stored, sent or
 * included in any descriptor — it is the path for a page whose link cannot be
 * shared (a signed URL, a private network, a page only the guest can reach).
 */
export async function openGenericSourceLocally(url: string): Promise<AppSnapshot> {
  return invokeSnapshot("open_generic_source_locally", { url });
}

/** M18A: the guest answers a metadata-match prompt. */
export async function confirmGenericSource(generation: number): Promise<AppSnapshot> {
  return invokeSnapshot("confirm_generic_source", { generation });
}

/** M18A: the host republishes its page descriptor with a new generation. */
export async function publishGenericSource(): Promise<AppSnapshot> {
  return invokeSnapshot("publish_generic_source", {});
}

export async function joinParty(inviteCode: string): Promise<AppSnapshot> {
  return invokeSnapshot("join_party", { inviteCode });
}

/** §16 invitation: render the invite link as a scannable QR (SVG). */
export async function inviteQrSvg(inviteUrl: string): Promise<string | null> {
  return invokeRawFallback<string | null>("invite_qr_svg", null, { inviteUrl });
}

/** §52 retention decision: keep the cached movie on this device. */
export async function retentionKeep(mediaId: string): Promise<boolean> {
  try {
    await invoke("retention_keep", { mediaId });
    return true;
  } catch (error) {
    console.error("retention_keep failed", error);
    return false;
  }
}

/** §52 retention decision: remove Movie Party's cache (never the host
 *  source file). */
export async function retentionRemove(mediaId: string): Promise<boolean> {
  try {
    await invoke("retention_remove", { mediaId });
    return true;
  } catch (error) {
    console.error("retention_remove failed", error);
    return false;
  }
}

/** §52 retention decision: save the cached movie to a chosen folder. */
export async function retentionSaveAs(
  mediaId: string,
  destination: string,
): Promise<string | null> {
  return invokeRawFallback<string | null>("retention_save_as", null, { mediaId, destination });
}

export type NativeInviteQueue = { revision: number; links: { id: number; url: string }[] };

export function listPendingDeepLinks(): Promise<NativeInviteQueue> {
  return invoke<NativeInviteQueue>("list_pending_deep_links");
}

export function acknowledgePendingDeepLink(id: number): Promise<NativeInviteQueue> {
  return invoke<NativeInviteQueue>("acknowledge_pending_deep_link", { id });
}

export function listenToDeepLinks(onQueueChange: () => void): Promise<UnlistenFn> {
  return listen("deep_link_opened", onQueueChange);
}

export function showJoinPartyForInvite(): Promise<AppSnapshot> {
  return invokeSnapshot("show_join_party_for_invite");
}

export async function markReady(): Promise<AppSnapshot> {
  return invokeSnapshot("mark_ready");
}

/**
 * Settings › General: rename this device's participant. The backend
 * validates (1–40 chars) and persists to the existing identity row, so
 * the device id and signing key — and therefore the peer trust chain —
 * are untouched.
 */
export async function setDisplayName(displayName: string): Promise<AppSnapshot> {
  return invokeSnapshot("set_display_name", { displayName });
}

/** Ready Check "Back to lobby": retract readiness, return to the lobby. */
export async function backToLobby(): Promise<AppSnapshot> {
  return invokeSnapshot("back_to_lobby");
}

export async function enterCinema(): Promise<AppSnapshot> {
  return invokeSnapshot("enter_cinema");
}

/** §25: host starts the backend-driven 3-2-1 countdown. The snapshot
 *  returns the pending operation whose deadline the UI animates from. */
export async function requestPlayCountdown(): Promise<AppSnapshot> {
  return invokeSnapshot("request_play_countdown");
}

/** §40: host-only Continue Without Guest — the explicit user override of
 *  the strict-sync guest gate. */
export async function continueWithoutGuest(): Promise<AppSnapshot> {
  return invokeSnapshot("continue_without_guest");
}

/** M13/M19B: the host's explicit uplink figure. `null` returns to the
 *  measured-or-conservative default. */
export async function setPartyUplinkBps(bitsPerSecond: number | null): Promise<AppSnapshot> {
  return invokeSnapshot("set_party_uplink_bps", { bitsPerSecond });
}

/** M13/M19B: host-only removal. The rest of the party stays seated. */
export async function removePartyMember(deviceId: string): Promise<AppSnapshot> {
  return invokeSnapshot("remove_party_member", { deviceId });
}

/** the persisted per-provider Shared diagnostic record. */
export type StoredProviderDiagnostic = {
  providerId: string;
  displayName: string;
  sharedAvailable: boolean;
  sharedReason: string;
  verifiedAtMs: number | null;
  sampleSeconds: number;
};

export async function listProviderDiagnostics(): Promise<StoredProviderDiagnostic[]> {
  return invoke<StoredProviderDiagnostic[]>("list_provider_diagnostics");
}

/** Compatibility wrapper for the retired diagnostic. Native refuses without capture or writes. */
export async function runProviderSharedDiagnostic(
  providerId: string,
): Promise<StoredProviderDiagnostic | null> {
  try {
    return await invoke<StoredProviderDiagnostic>("run_provider_shared_diagnostic", {
      providerId,
    });
  } catch (error) {
    console.error("run_provider_shared_diagnostic failed", error);
    return null;
  }
}

export type NativeVideoBounds = {
  x: number;
  y: number;
  width: number;
  height: number;
};

/**
 * Serialized surface-lifecycle queue. Tauri does not guarantee command
 * ordering across IPC calls, and Cinema's attach effect races in dev
 * (React StrictMode double-mount) and on fast view switches: without a
 * queue, a stale detach can land AFTER a fresh attach and tear down the
 * live player. Every attach/resize/detach is chained so the backend sees
 * them in exactly the order the UI issued them.
 */
let surfaceOpQueue: Promise<unknown> = Promise.resolve();

function enqueueSurfaceOp<T>(op: () => Promise<T>): Promise<T> {
  const run = surfaceOpQueue.then(op, op);
  // Keep the chain alive regardless of individual failures.
  surfaceOpQueue = run.catch(() => undefined);
  return run;
}

export async function attachNativeVideoSurface(bounds: NativeVideoBounds): Promise<AppSnapshot> {
  return enqueueSurfaceOp(() => invokeSnapshot("attach_native_video_surface", { bounds }));
}

export async function resizeNativeVideoSurface(bounds: NativeVideoBounds): Promise<AppSnapshot> {
  return enqueueSurfaceOp(() => invokeSnapshot("resize_native_video_surface", { bounds }));
}

export async function detachNativeVideoSurface(): Promise<AppSnapshot> {
  // No local catch: `invokeSnapshot` already logs and rejects, and a cleanup
  // call that reported `null` on failure was indistinguishable from one that
  // succeeded. Callers decide whether a failed detach is actionable.
  return enqueueSurfaceOp(() => invokeSnapshot("detach_native_video_surface"));
}

export async function pausePlayback(): Promise<AppSnapshot> {
  return invokeSnapshot("pause_playback");
}

export async function resumePlayback(): Promise<AppSnapshot> {
  return invokeSnapshot("resume_playback");
}

export async function seekRelative(deltaMs: number): Promise<AppSnapshot> {
  return invokeSnapshot("seek_relative", { deltaMs });
}

export async function handleFailureEvent(event: RuntimeFailureEvent): Promise<AppSnapshot> {
  return invokeSnapshot("handle_failure_event", { event });
}

export async function leaveParty(): Promise<AppSnapshot> {
  return invokeSnapshot("leave_party");
}
export function leavePartyForInvite(roomId: string, roomGeneration: number): Promise<AppSnapshot> {
  return invokeSnapshot("leave_party_for_invite", { roomId, roomGeneration });
}

export async function sendChatMessage(
  body: string,
  messageId: string,
  roomId: string,
  roomGeneration: number,
): Promise<AppSnapshot> {
  return invokeSnapshot("send_chat_message", { body, messageId, roomId, roomGeneration });
}

export async function sendReaction(reaction: string, roomId: string, roomGeneration: number): Promise<AppSnapshot> {
  return invokeSnapshot("send_reaction", { reaction, roomId, roomGeneration });
}

export async function setSharedControls(enabled: boolean, roomId: string, roomGeneration: number): Promise<AppSnapshot> {
  return invokeSnapshot("set_shared_controls", { enabled, roomId, roomGeneration });
}

export async function reportBufferStatus(
  positionMs: number,
  bufferAheadMs: number,
  stalled: boolean,
): Promise<AppSnapshot> {
  return invokeSnapshot("report_buffer_status", {
    positionMs,
    bufferAheadMs,
    stalled,
  });
}

export async function setCallMode(mode: CallMode): Promise<AppSnapshot> {
  return invokeSnapshot("set_call_mode", { mode });
}

export async function authorizeCallCapture(kind:"audio"|"video",sessionGeneration:number,captureRevision:number){
  return invokeSnapshot("authorize_call_capture",{kind,sessionGeneration,captureRevision});
}
export async function observedCallConnection(connected:boolean, sessionGeneration:number, captureRevision:number) {
  return invokeSnapshot("observed_call_connection",{connected,sessionGeneration,captureRevision});
}

export async function submitCallSignal(
  signal: {
    signalType: "OFFER" | "ANSWER" | "ICE" | "RENEGOTIATE";
    data: string;
  },
  toDeviceId: string,
  sessionGeneration: number,
  captureRevision: number,
): Promise<AppSnapshot> {
  return invokeSnapshot("submit_call_signal", { signal, toDeviceId, sessionGeneration, captureRevision });
}

export async function setMicrophoneEnabled(enabled: boolean, sessionGeneration: number, captureRevision: number): Promise<AppSnapshot> {
  return invokeSnapshot("set_microphone_enabled", { enabled, sessionGeneration, captureRevision });
}

export async function setCameraEnabled(enabled: boolean, sessionGeneration: number, captureRevision: number): Promise<AppSnapshot> {
  return invokeSnapshot("set_camera_enabled", { enabled, sessionGeneration, captureRevision });
}

/** M8A: duck the movie while a voice/video conversation is audible. */
export async function setCallDucking(enabled: boolean): Promise<AppSnapshot> {
  return invokeSnapshot("set_call_ducking", { enabled });
}

export type ManualPanelResult = "floating" | "docked" | "restoreNeeded" | "unavailable";
export type ManualPanelRequest =
  | { kind: "float"; lease: string; generation: number; roomId: string }
  | { kind: "dock"; lease: string };

export async function manualCompanionWindow(request: ManualPanelRequest): Promise<ManualPanelResult> {
  const value = await invokeChecked<unknown>("manual_companion_window", { request });
  if (value === "floating" || value === "docked" || value === "restoreNeeded" || value === "unavailable") return value;
  throw new Error("Movie Party returned an unknown window state.");
}

export async function setPrivacyMode(enabled: boolean, sessionGeneration?: number): Promise<AppSnapshot> {
  return invokeSnapshot("set_privacy_mode", { enabled, ...(sessionGeneration === undefined ? {} : { sessionGeneration }) });
}

export async function setGhostMode(enabled: boolean, sessionGeneration?: number): Promise<AppSnapshot> {
  return invokeSnapshot("set_ghost_mode", { enabled, ...(sessionGeneration === undefined ? {} : { sessionGeneration }) });
}

/**
 * Runs a snapshot command and returns its snapshot, or throws
 * [`BackendCommandError`].
 *
 * There is deliberately ONE wrapper, not a swallowing and a throwing variant.
 * Every snapshot command returns a bare `AppSnapshot` on the Rust side — never
 * `Option`, never `Result` — so a *resolved* call always yields an object, and a
 * `null` could only ever have meant "the command failed". Handing that back as a
 * value invited callers to treat failure as "nothing happened", which is how a
 * failed `leave_party` could still navigate Home. Failure is a rejection now, so
 * it cannot be mistaken for success.
 */
/** One identical diagnostic mapping for typed return-value commands. Omitted
 * arguments stay omitted, preserving each existing IPC request shape. */
async function invokeChecked<T>(command: string, ...args: [] | [Record<string,unknown>|undefined]): Promise<T> {
  try { return await invoke<T>(command,...args); }
  catch (error) {
    const failure=toBackendCommandError(command,error);
    console.error(failure.message,failure);
    throw failure;
  }
}

// Preserve the original nullable/empty result, argument shape and raw
// diagnostic for legacy commands that already use these exact fallbacks.
async function invokeRawFallback<T>(command: string, fallback: T, ...args: [] | [Record<string, unknown>]): Promise<T> {
  try { return await invoke<T>(command, ...args); }
  catch (error) { console.error(command + " failed", error); return fallback; }
}

function invokeSnapshot(command: string,args?: Record<string, unknown>): Promise<AppSnapshot> {
  return invokeChecked<AppSnapshot>(command,args);
}

// ── settings, first-run, and scheduling surfaces ───────────

export type PrerequisiteStatus = {
  id: string;
  label: string;
  state: "OK" | "NOT_REQUESTED" | "MISSING" | "OPTIONAL";
  detail: string;
};

export type StoredSchedule = {
  scheduleId: string;
  roomId: string;
  mediaId: string;
  scheduledStartUtcMs: number;
  plannedPreloadUtcMs: number;
  guestDeviceId: string;
  status: string;
  createdAtMs: number;
};

export type AppMetadataInfo = {
  appName: string;
  /** The application version, e.g. "0.9.9". Derived on the Rust side from the
   *  crate's package metadata, so it always matches the shipped manifests. */
  appVersion: string;
  /** The commit the binary was built from ("unknown" outside a git checkout),
   *  captured at build time so Diagnostics can name an exact build. */
  gitSha: string;
  /** Optional on older installed versions; exact source/build and target metadata. */
  sourceSha?: string;
  buildIdentity?: string;
  buildQualification?: string;
  targetOs?: string;
  targetArch?: string;
  protocolMajor: number;
  protocolMinor: number;
};

export async function getPrerequisiteStatuses(): Promise<PrerequisiteStatus[]> {
  return invokeChecked<PrerequisiteStatus[]>("get_prerequisite_statuses").catch(() => []);
}

export async function getAppMetadataInfo(): Promise<AppMetadataInfo | null> {
  return invokeChecked<AppMetadataInfo>("app_metadata").catch(() => null);
}

/** M9B: a proposed movie on the shared watchlist. */
export type WatchlistEntry = {
  entryId: string;
  title: string;
  year: number | null;
  tmdbId: number | null;
  posterPath: string | null;
  sourceKind: string;
  mediaId: string | null;
  priority: number;
  watched: boolean;
  addedByDeviceId: string;
  addedByName: string;
  createdAtMs: number;
  updatedAtMs: number;
  updatedByDeviceId: string;
  deleted: boolean;
};

/** M9B: what proposing a movie sends (identity and stamps are assigned by the backend). */
export type WatchlistInput = {
  title: string;
  year: number | null;
  tmdbId: number | null;
  posterPath: string | null;
  sourceKind: string;
  mediaId: string | null;
};

/** M9B: one interrupted party Home can offer to continue. */
export type ContinueCandidate = {
  sessionId: string;
  mediaId: string | null;
  mediaTitle: string;
  sourceKind: string;
  /** Sanitized source URL — credential-bearing URLs are never stored. */
  sourceLabel: string | null;
  positionMs: number;
  durationMs: number | null;
  participants: string[];
  updatedAtMs: number;
  roomId: string | null;
  /** A saved active checkpoint whose normal retirement/completion was not committed. */
  interruptedPlayback?: boolean;
};

/** The candidate plus the availability decision already made by the backend. */
export type ResumeView = ContinueCandidate & {
  canResume: boolean;
  blocked: "mediaMissing" | "privateLink" | "unknownSource" | "finished" | null;
};

/** What the UI records when a party is interrupted mid-movie. */
export type ContinueRecordInput = {
  mediaId: string | null;
  mediaTitle: string;
  sourceKind: string;
  sourceUrl: string | null;
  positionMs: number;
  durationMs: number | null;
  participants: string[];
  roomId: string | null;
};

export async function recordContinueWatching(input: ContinueRecordInput): Promise<ResumeView[]> {
  return invokeChecked<ResumeView[]>("record_continue_watching", { input });
}

export async function refreshContinueWatching(): Promise<ResumeView[]> {
  return invokeChecked<ResumeView[]>("refresh_continue_watching");
}

export async function dismissContinueWatching(sessionId: string): Promise<ResumeView[]> {
  return invokeChecked<ResumeView[]>("dismiss_continue_watching", { sessionId });
}

export async function clearContinueWatching(): Promise<ResumeView[]> {
  return invokeChecked<ResumeView[]>("clear_continue_watching");
}

export async function listWatchlist(): Promise<WatchlistEntry[]> {
  return invokeChecked<WatchlistEntry[]>("list_watchlist");
}

export async function addWatchlistEntry(input: WatchlistInput,fileChoice?:string): Promise<WatchlistEntry[]> {
  return invokeChecked<WatchlistEntry[]>("add_watchlist_entry", { input, fileChoice });
}

export function pickWatchlistFile():Promise<{choiceId:string;basename:string}|null>{
  return invokeChecked("pick_watchlist_file");
}
export function resolveWatchlistFile(entryId:string):Promise<string|null>{
  return invokeChecked("resolve_watchlist_file",{entryId});
}

export async function setWatchlistPriority(
  entryId: string,
  priority: number,
): Promise<WatchlistEntry[]> {
  return invokeChecked<WatchlistEntry[]>("set_watchlist_priority", { entryId, priority });
}

export async function moveWatchlistEntry(
  entryId: string,
  delta: number,
): Promise<WatchlistEntry[]> {
  return invokeChecked<WatchlistEntry[]>("move_watchlist_entry", { entryId, delta });
}

export type VisibleWatchlistMove = {
  entry: WatchlistEntry;
  neighbor: WatchlistEntry;
  delta: -1 | 1;
};

/** Exact displayed rows are revalidated with adjacency in the native DB transaction. */
export async function moveWatchlistProposedEntry(scope: VisibleWatchlistMove): Promise<WatchlistEntry[]> {
  return invokeChecked<WatchlistEntry[]>("move_watchlist_proposed_entry", { scope });
}

export async function setWatchlistWatched(
  entryId: string,
  watched: boolean,
): Promise<WatchlistEntry[]> {
  return invokeChecked<WatchlistEntry[]>("set_watchlist_watched", { entryId, watched });
}

export async function removeWatchlistEntry(entryId: string): Promise<WatchlistEntry[]> {
  return invokeChecked<WatchlistEntry[]>("remove_watchlist_entry", { entryId });
}

export async function listSchedules(): Promise<StoredSchedule[]> {
  return invokeChecked<StoredSchedule[]>("list_schedules");
}

export async function createAndBroadcastSchedule(input: {
  roomId: string;
  mediaId: string;
  scheduledStartUtcMs: number;
  plannedPreloadUtcMs: number;
  guestDeviceId: string;
  callMode: string;
}): Promise<string | null> {
  return invokeChecked<string>("create_and_broadcast_schedule", input).catch(() => null);
}

export async function cancelAndBroadcastSchedule(scheduleId: string): Promise<boolean> {
  return invokeChecked("cancel_and_broadcast_schedule", { scheduleId }).then(() => true, () => false);
}

/** MP-068: host edits the movie, start time and preload point of a live
 * schedule; the host broadcast converges every accepted guest. */
export async function updateAndBroadcastSchedule(input: {
  scheduleId: string;
  mediaId: string;
  plannedPreloadUtcMs: number;
  scheduledStartUtcMs: number;
}): Promise<boolean> {
  return invokeChecked("update_and_broadcast_schedule", input).then(() => true, () => false);
}

/** MP-068: host deletes a live schedule; the tombstone keeps a stale sync
 * replay from resurrecting it. */
export async function deleteSchedule(scheduleId: string): Promise<boolean> {
  return invokeChecked("delete_schedule", { scheduleId }).then(() => true, () => false);
}

export async function guestAcceptSchedule(
  scheduleId: string,
  accepted: boolean,
  revision: number,
): Promise<AppSnapshot> {
  return invokeSnapshot("guest_accept_schedule", { scheduleId, accepted, revision });
}

function toBackendCommandError(command: string, error: unknown): BackendCommandError {
  const detail =
    typeof error === "string"
      ? error
      : error instanceof Error
        ? error.message
        : safeStringify(error);
  return new BackendCommandError(command, detail || "backend exception");
}

function safeStringify(value: unknown): string {
  try {
    return JSON.stringify(value);
  } catch {
    return String(value);
  }
}

function sanitizeErrorDetail(detail: string): string {
  return detail
    .replace(/([A-Za-z]:\\|\/Users\/|\/Volumes\/|\/private\/|\/var\/|\/tmp\/)[^\s"'`]+/g, "[path]")
    .trim();
}

function extractErrorCode(detail: string): string {
  return detail.match(/\bMP-[A-Z]+(?:-[A-Z0-9]+)*-\d{3}\b/)?.[0] ?? "MP-BACKEND-001";
}

function classifyFailure(code: string): BackendFailureKind {
  if (code.startsWith("MP-NET-")) {
    return "network failure";
  }
  if (code.startsWith("MP-SYNC-") || code.startsWith("MP-ROOM-") || code.startsWith("MP-CTRL-")) {
    return "invalid state";
  }
  return "backend failure";
}

export function commandErrorMessage(error: unknown, fallback: string): string {
  if (error instanceof BackendCommandError) {
    if (/^MP-(DIRECT|WEB)-/.test(error.code)) return error.message.split(error.code + " ").at(-1) ?? fallback;
    return `${error.kind}: ${error.message}`;
  }

  if (error instanceof Error && error.message.trim().length > 0) {
    return sanitizeErrorDetail(error.message);
  }

  return fallback;
}

export async function initListener(): Promise<void> {
  await invoke("init_listener");
}

export async function listenToSnapshots(
  onSnapshot: (snapshot: AppSnapshot) => void,
): Promise<UnlistenFn> {
  const unlisten = await listen<AppSnapshot>("app_snapshot_pushed", (e) => {
    onSnapshot(e.payload);
  });
  try {
    await initListener();
    return unlisten;
  } catch (error) {
    unlisten();
    throw error;
  }
}


/** M5B: the host's explicitly labeled limited mode. */
export async function setProviderManualSync(enabled: boolean): Promise<AppSnapshot> {
  return invoke<AppSnapshot>("set_provider_manual_sync", { enabled });
}

export async function focusProviderPlayback(): Promise<AppSnapshot> {
  return invoke<AppSnapshot>("focus_provider_playback");
}

/** M14: the optional phone remote. The desktop is the server and the authority. */
export type MobileCapability =
  "viewRoom" | "controlPlayback" | "sendChat" | "react" | "watchlist" | "schedule";

export type MobileDeviceView = {
  deviceId: string;
  name: string;
  platform: string;
  capabilities: MobileCapability[];
  createdAtMs: number;
  lastSeenAtMs: number;
  online: boolean;
};

export type MobileStatus = {
  enabled: boolean;
  address: string | null;
  port: number;
  url: string | null;
  pairingCode: string | null;
  pairingSecondsLeft: number | null;
  devices: MobileDeviceView[];
  protocolVersion: number;
  maxDevices: number;
  error: string | null;
};

export async function getMobileStatus(): Promise<MobileStatus> {
  return invoke<MobileStatus>("mobile_status");
}

/** Turning the remote on needs a Tailscale address, so it can refuse. */
export async function startMobileRemote(): Promise<MobileStatus> {
  return invoke<MobileStatus>("mobile_start");
}

export async function stopMobileRemote(): Promise<MobileStatus> {
  return invoke<MobileStatus>("mobile_stop");
}

export async function newMobileCode(): Promise<MobileStatus> {
  return invoke<MobileStatus>("mobile_new_code");
}

export async function revokeMobileDevice(deviceId: string): Promise<MobileStatus> {
  return invoke<MobileStatus>("mobile_revoke_device", { deviceId });
}

export async function setMobileDeviceCapabilities(
  deviceId: string,
  capabilities: MobileCapability[],
): Promise<MobileStatus> {
  return invoke<MobileStatus>("mobile_set_device_capabilities", { deviceId, capabilities });
}

/** The remote's address as an SVG QR code: the page URL, no secret. */
export async function mobilePairingQr(): Promise<string> {
  return invoke<string>("mobile_pairing_qr");
}

/** The opt-in existing-browser companion, as Movie Party actually sees it. */
export type CompanionStatus = {
  listening: boolean;
  port: number;
  pairingCode: string | null;
  paired: boolean;
  connectionState?: "idle" | "waiting" | "paired" | "connected" | "expired" | "disconnected" | "permissionDenied";
  browser: string | null;
  protocol: number;
  granted: string[];
  refused: { capability: string; reason: string }[];
  error: string | null;
  guidance: string | null;
};

export async function getCompanionStatus(): Promise<CompanionStatus> {
  return invoke<CompanionStatus>("companion_status");
}

export async function startCompanion(): Promise<CompanionStatus> {
  return invoke<CompanionStatus>("companion_start");
}

export async function stopCompanion(): Promise<CompanionStatus> {
  return invoke<CompanionStatus>("companion_stop");
}

export async function newCompanionCode(): Promise<CompanionStatus> {
  return invoke<CompanionStatus>("companion_new_code");
}

export async function unlinkCompanion(): Promise<CompanionStatus> {
  return invoke<CompanionStatus>("companion_unlink");
}



export async function removeCompanionHost(browser: "chrome" | "edge"): Promise<void> {
  await invoke("companion_remove_host", { browser });
}

/** Where a device stands in the friendship lifecycle. Distinct from
 * `FriendConnectionState`, which describes the network, not the trust. */
export type FriendshipState =
  | "NOT_FRIENDS"
  | "INVITED"
  | "PENDING_ACCEPTANCE"
  | "ACCEPTED"
  | "BLOCKED"
  | "REMOVED"
  | "CONNECTION_UNAVAILABLE";

export type IncomingInvite = {
  nonce: string;
  displayName: string;
  peerKey: string;
  fingerprint: string;
  expiresAtMs: number;
  knownState: FriendshipState | null;
  warning: string | null;
};

export type SentInvite = {
  /** Invitation id, used to revoke this link before anyone accepts it. */
  nonce: string;
  link: string;
  expiresAtMs: number;
  fingerprint: string;
};

/** An invitation we issued that nobody has answered yet. */
export type OutgoingInvite = {
  nonce: string;
  /** Their tailnet address, when the link was created for a known peer. */
  recipientPeerKey: string | null;
  recipientName: string | null;
  issuedAtMs: number;
  expiresAtMs: number;
};

export async function requestSignedFriendInvite(): Promise<SentInvite> {
  return invoke<SentInvite>("friend_invite_signed");
}

export async function outgoingFriendInvites(): Promise<OutgoingInvite[]> {
  return invoke<OutgoingInvite[]>("outgoing_friend_invites");
}

/**
 * Withdraw an invitation link. Links are bearer tokens delivered through the
 * user's own messaging app, so this cannot delete somebody's copy; instead the
 * issuer refuses any acceptance that arrives for a revoked nonce, even one that
 * was pasted from a chat days later. It does not revoke Tailscale device
 * sharing — that is Tailscale's own admin console, not this app.
 */
export async function revokeFriendInvite(nonce: string): Promise<void> {
  await invoke("revoke_friend_invite", { nonce });
}

/** Invitations addressed to this device that still await a decision. */
export async function pendingFriendInvites(): Promise<IncomingInvite[]> {
  return invoke<IncomingInvite[]>("pending_friend_invites");
}

/** Read an invitation without committing anything. Accepting is a separate call. */
export async function previewFriendInvite(link: string): Promise<IncomingInvite> {
  return invoke<IncomingInvite>("preview_friend_invite", { link });
}

/**
 * The answer to an acceptance. `ACCEPTED` means the other side's signed
 * acknowledgement arrived in this run: the friendship now exists on both
 * devices. `PENDING` is honest doubt — the invitation is still valid here and
 * the claim was sent, but no signed answer came back, so nothing is claimed and
 * the screen offers a retry.
 */
export type AcceptanceResult = {
  friend: StoredFriend;
  status: "ACCEPTED" | "PENDING";
  /** Why it is still pending (a stable code such as MP-FRIEND-015). */
  detail: string | null;
  nonce: string;
};

export async function acceptFriendInvitation(nonce: string): Promise<AcceptanceResult> {
  return invoke<AcceptanceResult>("accept_friend_invitation", { nonce });
}

/** Re-send the identical signed acceptance to the issuer, now that they can be reached. */
export async function retryFriendAcceptance(nonce: string): Promise<AcceptanceResult> {
  return invoke<AcceptanceResult>("retry_friend_acceptance", { nonce });
}

export async function declineFriendInvitation(nonce: string): Promise<void> {
  await invoke("decline_friend_invitation", { nonce });
}

export async function blockFriend(peerKey: string): Promise<FriendshipState> {
  return invoke<FriendshipState>("block_friend", { peerKey });
}

export async function unblockFriend(peerKey: string): Promise<FriendshipState> {
  return invoke<FriendshipState>("unblock_friend", { peerKey });
}

export async function removeFriendTrust(peerKey: string): Promise<FriendshipState> {
  return invoke<FriendshipState>("remove_friend_trust", { peerKey });
}

export async function getFriendshipState(peerKey: string): Promise<FriendshipState | null> {
  return invoke<FriendshipState | null>("friendship_state", { peerKey });
}

/** Every saved friend's trust position, in one round trip. */
export async function friendTrustStates(): Promise<Record<string, FriendshipState>> {
  const rows = await invoke<[string, FriendshipState][]>("friendship_states");
  return Object.fromEntries(rows);
}

// ── Batch 9: guided friend + Tailscale onboarding ──────────────────────

export type OnboardingSide = "HOST" | "GUEST";
export type OnboardingMethod = "DEVICE_SHARING" | "TAILNET_MEMBERSHIP";
export type WizardStage =
  | "INVITE_FRIEND"
  | "CHOOSE_METHOD"
  | "TAILSCALE_APPROVAL"
  | "PEER_REACHABILITY"
  | "IDENTITY_VERIFICATION"
  | "FRIEND_READY";
export type CheckId =
  | "TAILSCALE_INSTALLED"
  | "TAILSCALE_SIGNED_IN"
  | "NODE_KEY_VALID"
  | "ADMIN_ABLE_TO_GRANT_ACCESS"
  | "FRIEND_INVITED"
  | "METHOD_CHOSEN"
  | "PEER_VISIBLE_ON_NETWORK"
  | "PEER_REACHABLE_THROUGH_TUNNEL"
  | "DIRECTION_WORKS_FOR_MOVIE_PARTY"
  | "MOVIE_PARTY_TRANSPORT_HANDSHAKE";
export type CheckState = "PASSED" | "WAITING" | "FAILED" | "NOT_APPLICABLE";
/** Requirement 15: only the last of these may be shown as "Connected". */
export type Connectedness = "NOT_ATTEMPTED" | "TUNNEL_REACHABLE_ONLY" | "MOVIE_PARTY_HANDSHAKED";
export type TailnetRole = "OWNER" | "ADMIN" | "LIMITED_USER" | "UNKNOWN";
export type NodeKeyState = "UNKNOWN" | "VALID" | "EXPIRING_SOON" | "EXPIRED";
export type DirectionEvidence = "REASONED_FROM_CODE_AND_DOCS" | "LIVE_VERIFIED_TWO_DEVICES";
export type ShareLinkKind = "TAILSCALE_INVITE" | "TAILSCALE_LOGIN" | "NOT_A_TAILSCALE_LINK";

/** Structured serde variants keep their payload in an object. */
export type PeerTopology =
  "SAME_TAILNET" | "UNKNOWN" | { SHARED_ACROSS_TAILNETS: { sharer: OnboardingSide } };
export type DirectionVerdict =
  "BOTH_DIRECTIONS_AVAILABLE" | "COMPATIBLE" | "UNKNOWN" | { INCOMPATIBLE: { remedy: string } };

export type WizardCheck = { id: CheckId; state: CheckState; code: string | null };
export type WizardIssue = {
  id: string;
  code: string;
  headline: string;
  guidance: string;
  blocking: boolean;
  stage: WizardStage;
};

export type OnboardingProgress = {
  stage: WizardStage;
  method: OnboardingMethod | null;
  checks: WizardCheck[];
  issues: WizardIssue[];
  topology: PeerTopology;
  direction: DirectionVerdict;
  connectedness: Connectedness;
  hasHandshakeProof: boolean;
  finished: boolean;
  waitingOnPartner: boolean;
};

export type MethodFacts = {
  method: OnboardingMethod;
  summary: string;
  grants: string[];
  limits: string[];
  adminNeededBy: OnboardingSide;
  recipientMustConsent: boolean;
  adminUrl: string;
};

export type TransportFlow = {
  name: string;
  startsFrom: OnboardingSide;
  needsReverseInitiation: boolean;
  evidence: string;
};

export type TailnetIdentity = {
  stableId: string | null;
  magicDnsSuffix: string | null;
  role: TailnetRole;
  keyExpiry: string | null;
  haveNodeKey: boolean | null;
  loginUrlPending: boolean;
};

/**
 * What Movie Party knows about a pasted Tailscale link. Deliberately metadata
 * only: the bearer token is never in this shape, so it cannot be rendered,
 * stored, or logged from it.
 */
export type ShareLinkSummary = {
  kind: ShareLinkKind;
  tokenFingerprint: string;
  tailnetHandleMatchesLocal: boolean | null;
};

export type OnboardingView = {
  active: boolean;
  connected: boolean;
  peerKey: string;
  displayName: string;
  mySide: OnboardingSide;
  progress: OnboardingProgress;
  shareLink: ShareLinkSummary | null;
  ourFingerprint: string;
  theirFingerprint: string | null;
  nodeKey: NodeKeyState;
  tailnet: TailnetIdentity | null;
  probe: PeerConnectionProbe | null;
  methods: MethodFacts[];
  flows: TransportFlow[];
  directionEvidence: DirectionEvidence;
  observedAtMs: number;
};

export type InvitationPackage = {
  text: string;
  method: OnboardingMethod;
  expiresAtMs: number;
  oneTime: boolean;
  carriesNoTailscaleSecret: boolean;
};

export async function onboardingView(): Promise<OnboardingView> {
  return invoke<OnboardingView>("onboarding_view");
}

export async function onboardingBegin(
  peerKey: string,
  mySide: OnboardingSide,
): Promise<OnboardingView> {
  return invoke<OnboardingView>("onboarding_begin", { peerKey, mySide });
}

export async function onboardingCancel(): Promise<void> {
  await invoke("onboarding_cancel");
}

export async function onboardingSetSide(mySide: OnboardingSide): Promise<OnboardingView> {
  return invoke<OnboardingView>("onboarding_set_side", { mySide });
}

export async function onboardingChooseMethod(method: OnboardingMethod): Promise<OnboardingView> {
  return invoke<OnboardingView>("onboarding_choose_method", { method });
}

/** Opens Tailscale's own admin page. Movie Party creates nothing itself. */
export async function onboardingOpenAdmin(): Promise<OnboardingView> {
  return invoke<OnboardingView>("onboarding_open_admin");
}

export async function onboardingPasteShareLink(link: string): Promise<ShareLinkSummary> {
  return invoke<ShareLinkSummary>("onboarding_paste_share_link", { link });
}

export async function onboardingOpenShareLink(): Promise<void> {
  await invoke("onboarding_open_share_link");
}

export async function onboardingReportLinkExpired(): Promise<OnboardingView> {
  return invoke<OnboardingView>("onboarding_report_link_expired");
}

export async function onboardingRefresh(): Promise<OnboardingView> {
  return invoke<OnboardingView>("onboarding_refresh");
}

export async function onboardingCheckReachability(): Promise<OnboardingView> {
  return invoke<OnboardingView>("onboarding_check_reachability");
}

export async function onboardingInvitationPackage(): Promise<InvitationPackage> {
  return invoke<InvitationPackage>("onboarding_invitation_package");
}

/** Stable MP-ONB code from a thrown command error, for honest failure copy. */
export function onboardingErrorCode(error: unknown): string | null {
  const text = error instanceof Error ? error.message : String(error);
  const match = text.match(/MP-ONB-\d{3}/);
  return match ? match[0] : null;
}

// ── Batch 10: Tailscale control-plane access ───────────────────────────

export type AccessOperation =
  | "CREATE_USER_INVITE"
  | "LIST_USER_INVITES"
  | "REVOKE_USER_INVITE"
  | "CREATE_DEVICE_SHARE"
  | "LIST_DEVICE_SHARES"
  | "REVOKE_DEVICE_SHARE"
  | "REMOVE_TAILNET_MEMBER"
  | "CREATE_AUTH_KEY";
export type AutomationVerdict =
  "AUTOMATABLE" | "DOCUMENTED_BUT_UNSCOPED" | "CONSOLE_ONLY" | "FORBIDDEN_BY_POLICY";
export type ShareRoleVerdict = "ALLOWED" | "NOT_ALLOWED" | "UNKNOWN";
export type DestructiveActionId =
  "REMOVE_MOVIE_PARTY_FRIEND" | "REVOKE_TAILSCALE_DEVICE_SHARE" | "REMOVE_TAILNET_MEMBER";
export type RevocationState = "NO_LONGER_VISIBLE" | "STILL_SHARED" | "UNKNOWN";

export type CapabilityRow = {
  operation: AccessOperation;
  verdict: AutomationVerdict;
  requiredRole: string;
  scope: string | null;
  evidenceQuote: string;
  evidenceUrl: string;
  productResponse: string;
};

export type AccessMatrixView = {
  rows: CapabilityRow[];
  anyAutomatable: boolean;
  sharedWithExternalUserNote: string;
};

export type SharePlan = {
  deviceName: string;
  tailnetSuffix: string | null;
  recipient: string;
  lifetimeDays: number;
  role: ShareRoleVerdict;
  consoleUrl: string;
};

export type SharePlanView = {
  plan: SharePlan;
  roleAllowed: boolean;
  roleUnknown: boolean;
  confirmation: string;
  notPerformed: string;
};

export type RevocationView = {
  peerKey: string;
  state: RevocationState;
  copy: string;
  consoleUrl: string | null;
};

export async function tailscaleAccessMatrix(): Promise<AccessMatrixView> {
  return invoke<AccessMatrixView>("tailscale_access_matrix");
}

export async function tailscaleSharePlan(
  recipient: string,
  lifetimeDays: number,
): Promise<SharePlanView> {
  return invoke<SharePlanView>("tailscale_share_plan", { recipient, lifetimeDays });
}

export async function tailscaleRevocationState(peerKey: string): Promise<RevocationView> {
  return invoke<RevocationView>("tailscale_revocation_state", { peerKey });
}

/** Opens the admin page for one of the two console-only actions. */
export async function tailscaleOpenConsole(action: DestructiveActionId): Promise<void> {
  await invoke("tailscale_open_console", { action });
}

// ── M12: expanded social and discovery ──────────────────────────────────────

/** M12: one friend's vote on a recommendation. `0` is a withdrawn vote. */
export type RecommendationVote = {
  voterDeviceId: string;
  value: number;
  updatedAtMs: number;
  updatedByDeviceId: string;
};

/** M12: a movie someone proposed, with everyone's current votes. */
export type Recommendation = {
  recommendationId: string;
  title: string;
  year: number | null;
  tmdbId: number | null;
  sourceKind: string;
  mediaId: string | null;
  note: string | null;
  addedByDeviceId: string;
  addedByName: string;
  createdAtMs: number;
  updatedAtMs: number;
  updatedByDeviceId: string;
  deleted: boolean;
  votes: RecommendationVote[];
};

/** M12: what proposing a movie sends (ids and stamps come from the backend). */
export type RecommendationInput = {
  title: string;
  year: number | null;
  tmdbId: number | null;
  sourceKind: string;
  mediaId: string | null;
  note: string | null;
};

/**
 * M12: one watched title. There is deliberately no field for a page address or
 * a file path: the provider is a short id, and `mediaId`/`partyId` never leave
 * this device.
 */
export type WatchHistoryEntry = {
  historyId: string;
  title: string;
  year: number | null;
  tmdbId: number | null;
  provider: string | null;
  sourceKind: string;
  mediaId: string | null;
  partyId: string | null;
  deviceId: string;
  startedAtMs: number;
  endedAtMs: number;
  watchedMs: number;
  durationMs: number | null;
  completed: boolean;
  deleted: boolean;
  updatedAtMs: number;
  updatedByDeviceId: string;
};

/** M12: what the runtime records when a movie stops. */
export type WatchHistoryInput = {
  title: string;
  year: number | null;
  tmdbId: number | null;
  provider: string | null;
  sourceKind: string;
  mediaId: string | null;
  partyId: string | null;
  startedAtMs: number;
  watchedMs: number;
  durationMs: number | null;
};

/** M12: one device's viewing totals — counts only, never titles. */
export type ViewingStats = {
  deviceId: string;
  displayName: string;
  partiesJoined: number;
  titlesWatched: number;
  minutesWatched: number;
  updatedAtMs: number;
  updatedByDeviceId: string;
};

/** M12: the room's combined numbers. */
export type RoomTotals = {
  participants: number;
  titlesWatched: number;
  minutesWatched: number;
};

/** M12: one episode in a playlist. `mediaId` is the host's local identity. */
export type EpisodeItem = {
  episodeId: string;
  ordinal: number;
  title: string;
  sourceKind: string;
  mediaId: string | null;
  durationMs: number | null;
  watched: boolean;
  deleted: boolean;
  updatedAtMs: number;
  updatedByDeviceId: string;
};

export type EpisodeInput = {
  title: string;
  sourceKind: string;
  mediaId: string | null;
  durationMs: number | null;
};

/** M12: an ordered set of episodes, host-owned and peer-merged. */
export type EpisodePlaylist = {
  playlistId: string;
  title: string;
  addedByDeviceId: string;
  createdAtMs: number;
  updatedAtMs: number;
  updatedByDeviceId: string;
  deleted: boolean;
  items: EpisodeItem[];
};

/** M12: where the live party sits in a playlist. Host-authoritative. */
export type EpisodeCursor = {
  playlistId: string;
  episodeId: string;
  ordinal: number;
};

/** M12: what this device is allowed to share. Both default to off. */
export type SocialSharePolicy = {
  shareHistory: boolean;
  shareStats: boolean;
};

/** M12: everything the Discover screen renders. */
export type SocialView = {
  recommendations: Recommendation[];
  history: WatchHistoryEntry[];
  localStats: ViewingStats | null;
  peerStats: ViewingStats[];
  totals: RoomTotals;
  playlists: EpisodePlaylist[];
  sharePolicy: SocialSharePolicy;
  currentEpisode: EpisodeCursor | null;
};

export type TransitionHoldReason =
  "notEveryoneReady" | "partyInactive" | "currentEpisodeUnknown" | "noFurtherEpisodes";

/** M12: the answer to "may the room move to the next episode?". */
export type EpisodeTransition =
  | {
      kind: "advance";
      playlistId: string;
      episodeId: string;
      ordinal: number;
      fromEpisodeId: string | null;
      hold: null;
      message: string;
    }
  | { kind: "hold"; playlistId: null; hold: TransitionHoldReason; message: string }
  | { kind: "complete"; playlistId: string; hold: null; message: string };

export async function getSocialView(): Promise<SocialView> {
  return invokeChecked<SocialView>("get_social_view");
}

export async function addRecommendation(input: RecommendationInput): Promise<SocialView> {
  return invokeChecked<SocialView>("add_recommendation", { input });
}

/** `value` is 1 (up), -1 (down) or 0 (withdraw). */
export async function voteRecommendation(
  recommendationId: string,
  value: number,
): Promise<SocialView> {
  return invokeChecked<SocialView>("vote_recommendation", { recommendationId, value });
}

export async function removeRecommendation(recommendationId: string): Promise<SocialView> {
  return invokeChecked<SocialView>("remove_recommendation", { recommendationId });
}

export async function recordWatchHistory(input: WatchHistoryInput): Promise<SocialView> {
  return invokeChecked<SocialView>("record_watch_history", { input });
}

export async function clearWatchHistory(): Promise<SocialView> {
  return invokeChecked<SocialView>("clear_watch_history");
}

export async function setSocialSharePolicy(policy: SocialSharePolicy): Promise<SocialView> {
  return invokeChecked<SocialView>("set_social_share_policy", { policy });
}

export async function createEpisodePlaylist(
  title: string,
  episodes: EpisodeInput[],
): Promise<SocialView> {
  return invokeChecked<SocialView>("create_episode_playlist", { title, episodes });
}

export async function addPlaylistEpisode(
  playlistId: string,
  input: EpisodeInput,
): Promise<SocialView> {
  return invokeChecked<SocialView>("add_playlist_episode", { playlistId, input });
}

export async function removePlaylistEpisode(
  playlistId: string,
  episodeId: string,
): Promise<SocialView> {
  return invokeChecked<SocialView>("remove_playlist_episode", { playlistId, episodeId });
}

export async function deleteEpisodePlaylist(playlistId: string): Promise<SocialView> {
  return invokeChecked<SocialView>("delete_episode_playlist", { playlistId });
}

export async function advanceEpisode(
  playlistId: string,
  currentEpisodeId: string | null,
): Promise<EpisodeTransition> {
  return invokeChecked<EpisodeTransition>("advance_episode", { playlistId, currentEpisodeId });
}

/** Merge with the room now (a guest pushes, a host broadcasts). */
export async function pushLocalSocialToHost(): Promise<void> {
  await invokeChecked("push_local_social_to_host");
}

/** M12: which surface a search hit came from — also the facet filter. */
export type SocialSearchKind = "recommendation" | "history" | "playlist";

/** M12: one ranked hit from the local discovery index. */
export type SocialSearchHit = {
  kind: SocialSearchKind;
  documentId: string;
  title: string;
  note: string;
  provider: string;
  score: number;
  matchedTerms: string[];
};

/**
 * Search the local discovery index.
 *
 * The index lives in this device's SQLite database and is restated from the
 * social tables on every change, so results are the same offline as online.
 * `kinds` empty means every surface.
 */
export async function searchSocial(
  query: string,
  kinds: SocialSearchKind[] = [],
  limit?: number,
): Promise<SocialSearchHit[]> {
  return invokeChecked<SocialSearchHit[]>("search_social", { query, kinds, limit });
}

/** M15: a subtitle style as the desktop stores and applies it. */
export type SubtitleStyle = {
  fontScale: number;
  positionPercent: number;
  backgroundOpacity: number;
  outline: number;
  bold: boolean;
};

/** M15: one advanced mode and whether measurement has earned its default. */
export type AdvancedModeGate = {
  mode: "adaptiveQuality" | "authorizedTranscode" | "pictureInPicture" | "unprotectedSharing";
  enabledByDefault: boolean;
  evidence: {
    latencyP95Ms: number;
    cpuDeltaPercent: number;
    bandwidthBps: number;
    driftMs: number;
    samples: number;
  } | null;
};

export type AdvancedModeBudget = {
  mode: AdvancedModeGate["mode"];
  maxLatencyP95Ms: number;
  maxCpuDeltaPercent: number;
  maxDriftMs: number;
  minSamples: number;
};

/** M15: the whole advanced-playback state, as the panel renders it. */
export type PlaybackAdvancedSnapshot = {
  revision?: number;
  qualityScope?: string | null;
  qualityMode: "original" | "adaptive" | { fixed: string };
  qualityTier: string;
  sourceHeight: number;
  ladder: string[];
  subtitles: {
    active: boolean;
    format: "plain" | "ass" | "bitmap" | null;
    language: string | null;
    style: SubtitleStyle;
  };
  /** What libmpv reported after the style was applied (M20B). */
  effectiveSubtitle: Array<[string, string]>;
  pip: {
    active: boolean;
    adapter: string | null;
    reportsPosition: boolean;
    closesOnRouteChange: boolean;
  };
  sharing: {
    sharing: boolean;
    active: {
      fingerprint: string;
      displayName: string;
      grantedAtMs: number;
      roomId?: string | null;
      sessionGeneration?: number;
      revoked?: boolean;
    } | null;
    history: Array<{
      fingerprint: string;
      displayName: string;
      grantedAtMs: number;
      roomId?: string | null;
      sessionGeneration?: number;
      revoked?: boolean;
    }>;
  };
  /** The rendition actually playing, once the host switched off the original. */
  rendition: {
    tier: string;
    mediaId: string;
    height: number;
    durationMs: number;
    encoder: string;
  } | null;
  /** A supervised encode in progress. */
  transcode: { requestId?:string; tier: string; height: number; percent: number } | null;
  /** Real pipeline samples recorded for adaptive quality (M20B). */
  liveSamples: number;
  playing: boolean;
  isHost: boolean;
  transferActive: boolean;
  encoderAvailable?: boolean;
  deviceOptions?: DevicePlaybackOptions;
  deviceEffective?: Array<[string, string]>;
  /** The loaded media, as the runtime sees it. */
  source: {
    displayName: string;
    height: number | null;
    providerBacked: boolean;
    shareable: boolean;
  } | null;
  modes: AdvancedModeGate[];
  budgets: AdvancedModeBudget[];
  lastRefusal: { code: string; reason: string } | null;
};

export type PlaybackMeasurementReport = {
  quality: { samples: number; p95Us: number; maxUs: number };
  subtitles: { samples: number; p95Us: number; maxUs: number };
  pictureInPicture: { samples: number; p95Us: number; maxUs: number };
  withinBudget: Array<AdvancedModeGate["mode"]>;
};

export type PlaybackAdapter = AppSnapshot["playback"]["adapter"];

/** M15: read the room's advanced playback state. */
export async function getPlaybackAdvancedSnapshot(): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("playback_advanced_snapshot");
}

/** M15/M20B: refresh the advanced surfaces from trusted runtime state. */
export async function notePlaybackAdvancedSource(): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("note_playback_advanced_source");
}

/**
 * M20B: one measured reading of the live pipeline. Adaptive quality needs
 * several before it may open; the runtime decides, not the panel.
 */
export async function samplePlaybackQuality(): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("sample_playback_quality");
}

/** M15: "original" (the default) or "adaptive" (only with measured evidence). */
export async function setPlaybackQualityMode(
  mode: "original" | "adaptive",
): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("set_playback_quality_mode", { mode });
}

/**
 * M15/M20B: hold one tier explicitly. Non-original tiers run a real encode and
 * switch the host's source; the promise resolves only when that rendition is
 * playing, and rejects (keeping the original) when it is not.
 */
export async function setPlaybackQualityTier(tier:string,scope?:string|null): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("set_playback_quality_tier", {tier,scope});
}

/** M20B: stop a running encode; the original keeps playing. */
export async function cancelPlaybackTranscode(scope?:string|null,requestId?:string): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("cancel_playback_transcode",{scope,requestId});
}

/** M15: apply a subtitle style on the surface that owns the picture. */
export async function setPlaybackSubtitleStyle(
  style: SubtitleStyle,
): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("set_playback_subtitle_style", { style });
}

export type DevicePlaybackOptions = {volume: number; muted: boolean; subtitleDelayMs: number; aspect: "auto" | "wide" | "classic"};
export function setPlaybackDeviceOptions(options: DevicePlaybackOptions): Promise<PlaybackAdvancedSnapshot> {
  return invoke("set_playback_device_options", { options });
}

/** M16: one audio or subtitle track libmpv reports for the loaded movie. */
export type PlaybackTrack = {
  id: number;
  kind: "audio" | "subtitle";
  language: string | null;
  title: string | null;
  codec: string | null;
};

/** M16: the track list plus the selections libmpv actually holds. */
export type PlaybackTracks = {
  audio: PlaybackTrack[];
  subtitles: PlaybackTrack[];
  selectedAudio: number | null;
  selectedSubtitle: number | null;
};

/** M16: read the tracks of the movie the local player has loaded. */
export async function getPlaybackTracks(): Promise<PlaybackTracks> {
  return invoke<PlaybackTracks>("playback_tracks");
}

/** M16: choose a track on this device only; `id: null` turns the kind off. */
export async function selectPlaybackTrack(
  kind: PlaybackTrack["kind"],
  id: number | null,
): Promise<PlaybackTracks> {
  return invoke<PlaybackTracks>("select_playback_track", { kind, id });
}

/** M17A: pick a subtitle file on this device; null when the dialog was closed. */
export async function pickSubtitleFile(): Promise<string | null> {
  try {
    return await invoke<string>("pick_subtitle_file");
  } catch {
    return null;
  }
}

/** M17A: load a chosen subtitle file into the live player on this device. */
export async function addExternalSubtitle(path: string, select = true): Promise<PlaybackTracks> {
  return invoke<PlaybackTracks>("add_external_subtitle", { path, select });
}

/** M15: enter or leave picture-in-picture for the playing surface. */
export async function setPlaybackPictureInPicture(
  enabled: boolean,
): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("set_playback_picture_in_picture", { enabled });
}

/**
 * M20B: whether the floating window is really on screen. Poll this after the
 * person may have closed it by hand, or after a route change.
 */
export async function getPlaybackPictureInPictureState(): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("playback_picture_in_picture_state");
}

/** M15/M20B: share the film the runtime has loaded with this room. */
export async function grantPlaybackShare(scope?:string|null): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("grant_playback_share",{scope});
}

/** M15: stop sharing immediately; the audit trail keeps the grant. */
export async function revokePlaybackShare(scope?:string|null): Promise<PlaybackAdvancedSnapshot> {
  return invoke<PlaybackAdvancedSnapshot>("revoke_playback_share",{scope});
}

/** M15: measure the decision paths this machine can measure. */
export async function runPlaybackMeasurement(): Promise<PlaybackMeasurementReport> {
  return invoke<PlaybackMeasurementReport>("run_playback_measurement");
}

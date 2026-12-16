import { YoutubeSlot, YoutubePanel } from "../youtube/YoutubePanel";
import { useCallback, useEffect, useMemo, useRef, useState, type SyntheticEvent } from "react";
import { runLocalPeerConnectionLoopback } from "../call/webrtc";
import { startPeerMesh, type PeerCallView, type PeerMesh } from "../call/peerMesh";
import { callCapacityAdvice, callCapacityNote, partyCameraAllowed } from "../call/callCapacity";
import {
  enumerateCallDevices,
  readCallDevicePreferences,
  resolveCallDevicePreferences,
  writeCallDevicePreferences,
  CALL_DEVICES_CHANGED_EVENT,
  type CallDevicePreferences,
} from "../call/mediaDevices";
import {
  pausePlayback,
  attachNativeVideoSurface,
  detachNativeVideoSurface,
  resumePlayback,
  resizeNativeVideoSurface,
  sendChatMessage,
  sendReaction as sendBackendReaction,
  seekRelative,
  setCameraEnabled,
  setGhostMode,
  setMicrophoneEnabled,
  setPrivacyMode,
  setSharedControls,
  submitCallSignal,
  removePartyMember,
  type AppSnapshot,
} from "../backend/appRuntime";
import { CallTile } from "../overlays/CallTile";
import { GroupCallStrip, type GroupCallMemberView } from "../overlays/GroupCallStrip";
import type { CallTileSessionState } from "../overlays/callTileState";
import { BufferingOverlay } from "../overlays/BufferingOverlay";
import { MovieFinishedOverlay } from "../overlays/MovieFinishedOverlay";
import { ProviderStatusOverlay } from "../overlays/ProviderStatusOverlay";
import { FloatingReactions, ReactionTray } from "../overlays/ReactionTray";
import { GroupRosterOverlay } from "../components/mp/GroupRosterOverlay";
import { ReconnectOverlay, reconnectLatchAfter } from "../overlays/ReconnectOverlay";
import {
  backToLobby,
  continueWithoutGuest,
  createLocalParty,
  pickMediaFile,
  setPlaybackSubtitleStyle,
  type PlaybackTracks,
} from "../backend/appRuntime";
import { loadPersonalization } from "../playback/personalization";
import { ErrorScreenView, extractMpCode } from "./ErrorScreenView";
import {
  isMovieEnded,
  playbackControlsEnabled,
  playbackToggleAction,
  shouldShowBufferingOverlay,
  syncIndicatorFor,
} from "./cinemaEndState";
import { ChatCompose, ChatHistoryCard } from "../components/mp/ChatOverlay";
import { emptyBubbleQueue, enqueueChatBubble, type ChatBubbleQueue } from "../chat/bubbleQueue";
import { ChatBubbles } from "../overlays/ChatBubbles";
import { CinemaControls } from "../components/mp/CinemaControls";
import { TrackMenu } from "../components/mp/TrackMenu";
import { SilkBackground } from "../components/mp/SilkBackground";
import { StatusIndicator } from "../components/mp/StatusIndicator";
import type { MouseEvent } from "react";
import { useReducedMotion } from "../hooks/useReducedMotion";
import {
  canToggleChat,
  closedChatOverlay,
  isChatOverlayOpen,
  openChatManually,
  type ChatOverlayVisibility,
} from "../chat/overlayState";
import {
  captureGhostUiSnapshot,
  restoreGhostUiSnapshot,
  type GhostUiSnapshot,
} from "../social/ghostUiState";

type CinemaViewProps = {
  snapshot: AppSnapshot;
  onSnapshot: (snapshot: AppSnapshot) => void;
  onLeave: () => void;
  callTileSession: CallTileSessionState;
  onCallTileSessionChange: (next: CallTileSessionState) => void;
};

const chatBodyLimitBytes = 2_000;
/** M19C: the wire vocabulary, narrowed to what the mesh can route. */
function asCallSignalType(
  value: string,
): "OFFER" | "ANSWER" | "ICE" | "RENEGOTIATE" | null {
  switch (value.toUpperCase()) {
    case "OFFER":
      return "OFFER";
    case "ANSWER":
      return "ANSWER";
    case "ICE":
      return "ICE";
    case "RENEGOTIATE":
      return "RENEGOTIATE";
    default:
      return null;
  }
}

const privacyNoticeMs = 2_200;
const ghostNoticeMs = 800;
/** M19C: how often each pair's getStats() counters are read for the overlay. */
const callStatsSampleMs = 4_000;
/** camera-degradation notice duration (movie-first policy). */
const cameraNoticeMs = 3_200;
/** How long a failed control action's explanation stays on screen. */
const controlNoticeMs = 2_600;
/**
 * F30: bounded retry for a failed call start. One automatic retry covers the
 * transient cases (a device briefly busy, a dismissed-then-granted prompt)
 * without looping against a permanent one such as denied permission.
 */
const CALL_START_MAX_RETRIES = 1;
const CALL_START_RETRY_DELAY_MS = 1_500;
/**
 * The floating call/chat tile must never cover the control dock's final
 * action row (Leave / play / chat buttons at the bottom of the screen).
 * The dock occupies ~112px (progress + buttons + paddings); 132px adds
 * the dock's breathing room so a dropped tile always lands above it.
 */
const CINEMA_DOCK_RESERVED_BOTTOM_PX = 132;

/**
 * the production call path is the real cross-device session.
 * The loopback self-test stays available only as a dev diagnostic on
 * localhost behind an explicit opt-in flag (§30: unfinished/
 * diagnostic features behind flags), so default behavior never silently
 * falls back to a fake call (§29).
 */
function isCallLoopbackSelfTestEnabled(): boolean {
  if (typeof window === "undefined") {
    return false;
  }
  const isLocalDev =
    window.location.hostname === "localhost" || window.location.hostname === "127.0.0.1";
  if (!isLocalDev) {
    return false;
  }
  try {
    return window.localStorage.getItem("mp:call-loopback-selftest") === "1";
  } catch {
    return false;
  }
}

function formatMs(ms: number): string {
  const totalSeconds = Math.floor(ms / 1_000);
  const hours = Math.floor(totalSeconds / 3_600);
  const minutes = Math.floor((totalSeconds % 3_600) / 60);
  const seconds = totalSeconds % 60;
  if (hours > 0) {
    return `${String(hours)}:${String(minutes).padStart(2, "0")}:${String(seconds).padStart(2, "0")}`;
  }
  return `${String(minutes)}:${String(seconds).padStart(2, "0")}`;
}

export function CinemaView({
  snapshot,
  onSnapshot,
  onLeave,
  callTileSession,
  onCallTileSessionChange,
}: CinemaViewProps) {
  const [draft, setDraft] = useState("");
  const [chatVisibility, setChatVisibility] = useState<ChatOverlayVisibility>(closedChatOverlay);
  const [reactionWarning, setReactionWarning] = useState("");
  // §Reactions: the tray is CLOSED by default. The dock's emoji button
  // toggles it; an open tray auto-hides after 5s of no interaction so the
  // movie surface stays clean (Movie-first, PRD §1).
  const [reactionTrayOpen, setReactionTrayOpen] = useState(false);
  const [controlsVisible, setControlsVisible] = useState(true);
  // M16: the live track list from libmpv. `selectedSubtitle` is what decides
  // whether chat bubbles step aside for a subtitle, replacing a hardcoded false.
  const [localTracks, setLocalTracks] = useState<PlaybackTracks | null>(null);
  // M17A: the chat stack reserves exactly the band libass draws the chosen
  // subtitle size into, instead of a fixed 15 % of the frame.
  const [subtitleFontScale] = useState(() => loadPersonalization().subtitleStyle.fontScale);
  const [subtitlePosition] = useState(() => loadPersonalization().subtitleStyle.positionPercent);
  // M16: the subtitle style is a stored preference, and libmpv only exists once
  // the picture starts. Apply it exactly once per session when playback begins.
  const subtitleStyleApplied = useRef(false);
  const [privacyNotice, setPrivacyNotice] = useState("");
  const [hasUnreadChat, setHasUnreadChat] = useState(false);
  // ADR-0003 / §35: lower-third ephemeral bubble queue.
  const [bubbleQueue, setBubbleQueue] = useState<ChatBubbleQueue>(emptyBubbleQueue);
  // §66: measured movie height drives the subtitle-zone bubble offset.
  const [movieHeightPx, setMovieHeightPx] = useState(0);
  // §40: Keep Waiting dismissal for the disconnect decision buttons.
  const [reconnectDismissed, setReconnectDismissed] = useState(false);
  // M19B: host-only removal from the cinema roster overlay.
  const [groupRosterError, setGroupRosterError] = useState<string | null>(null);
  const [removingDeviceId, setRemovingDeviceId] = useState<string | null>(null);
  const [cameraManuallyEnabled, setCameraManuallyEnabled] = useState(false);
  const [microphoneManuallyEnabled, setMicrophoneManuallyEnabled] = useState(false);
  const [callLocalStream, setCallLocalStream] = useState<MediaStream | null>(null);
  // M19C: one entry per authorized member, each with its own pair and stream.
  const [callPeers, setCallPeers] = useState<PeerCallView[]>([]);
  const [focusedCallDeviceId, setFocusedCallDeviceId] = useState<string | null>(null);
  const [callStripCollapsed, setCallStripCollapsed] = useState(false);
  /**
   * Mirrors `callSessionRef.current !== null` as state so the signal-cursor
   * effect re-runs when a held batch (signals that arrived while the
   * mesh was still starting) must flush the moment the session goes
   * live — callSignals alone would not change at that instant.
   */
  const [callSessionLive, setCallSessionLive] = useState(false);
  const prefersReducedMotion = useReducedMotion();
  const callSessionKey = useRef("");
  const callSessionRef = useRef<PeerMesh | null>(null);
  const callSignalCursorRef = useRef(0);
  /**
   * While true, the signal-cursor effect holds: a session is starting and
   * signals arriving in the interim (e.g. the host's OFFER while the
   * guest's session is still acquiring media) must land on the fresh
   * session rather than being skipped as stale.
   */
  const callSessionStartingRef = useRef(false);
  /**
   * F30: a transient start failure must not permanently disable the call.
   *
   * `callSessionKey` gates the start effect (`=== nextKey` returns early), and
   * the failure path used to leave it set — so one getUserMedia/start error
   * disabled the call for that (mode, role, privacy) combination until
   * something else happened to change the key, with no retry and no way out.
   * The key is now cleared on failure and ONE bounded retry is scheduled, so
   * recovery is deterministic and cannot loop against a permanent failure
   * (e.g. permission denied).
   */
  const [callRetryNonce, setCallRetryNonce] = useState(0);
  const callRetryCountRef = useRef(0);
  const controlsTimer = useRef<number | null>(null);
  const previousChatLength = useRef(snapshot.chat.length);
  const movieFrameRef = useRef<HTMLDivElement | null>(null);
  const ghostUiSnapshotRef = useRef<GhostUiSnapshot | null>(null);
  const isGhostMode = snapshot.ghostMode;
  const isPrivacyMode = snapshot.privacyMode;
  const isHost = snapshot.room.role === "HOST";
  const sharedControls = snapshot.room.sharedControls;
  const snapshotCameraEnabled = snapshot.call.camera.enabled;
  const snapshotMicrophoneEnabled = snapshot.call.microphone.enabled;
  const localCameraEnabled = snapshotCameraEnabled && cameraManuallyEnabled;
  const localMicrophoneEnabled = snapshotMicrophoneEnabled && microphoneManuallyEnabled;
  const callMode = snapshot.call.mode;
  const movieTitle = snapshot.media?.filename ?? snapshot.provider.url ?? "Movie";
  const localMediaId = snapshot.media?.mediaId;
  const playerHasFailed = snapshot.player.state === "PLAYER_ERROR";
  const playerIsPreparing =
    playerHasFailed ||
    snapshot.player.presentation.mode === "UNAVAILABLE" ||
    snapshot.player.state === "STOPPED";
  const peer = snapshot.participants.find((participant) => participant.role !== snapshot.room.role);
  const peerName = peer?.displayName ?? "Peer";
  // M19C: participants[0] is this device (the backend lists the local member
  // first); every other entry is a member this device can hold a pair with.
  const selfDeviceId = snapshot.participants[0]?.id ?? "";
  const callRoster = useMemo(
    () =>
      snapshot.participants
        .filter((participant) => participant.connected || participant.id === selfDeviceId)
        .map((participant) => ({
          deviceId: participant.id,
          role: participant.role === "HOST" ? ("HOST" as const) : ("GUEST" as const),
          displayName: participant.displayName,
          connected: participant.connected,
          cameraEnabled: participant.cameraEnabled,
          microphoneEnabled: participant.microphoneEnabled,
        })),
    [snapshot.participants, selfDeviceId],
  );
  const callRosterKey = callRoster.map((member) => `${member.deviceId}:${member.role}`).join(",");
  const remoteCallMemberCount = callRoster.filter(
    (member) => member.deviceId !== selfDeviceId,
  ).length;
  const nameOfDevice = (deviceId: string) =>
    callRoster.find((member) => member.deviceId === deviceId)?.displayName ?? "a participant";
  // The tile shows the member the host/guest focused (or the first pair), so a
  // group keeps exactly one large surface and the movie stays dominant.
  const focusedCallPeer =
    callPeers.find((entry) => entry.deviceId === focusedCallDeviceId) ?? callPeers[0] ?? null;
  const focusedCallMember = focusedCallPeer
    ? callRoster.find((member) => member.deviceId === focusedCallPeer.deviceId)
    : null;
  const groupCallMembers: GroupCallMemberView[] = callPeers.map((entry) => {
    const member = callRoster.find((candidate) => candidate.deviceId === entry.deviceId);
    return {
      deviceId: entry.deviceId,
      displayName: member?.displayName ?? "Guest",
      stream: entry.stream,
      state: entry.state,
      cameraEnabled: member?.cameraEnabled ?? entry.state === "connected",
      microphoneEnabled: member?.microphoneEnabled ?? entry.state === "connected",
      errorCode: entry.errorCode,
      outboundKbps: entry.stats ? entry.stats.outboundKbps : null,
    };
  });
  const callCapacity = useMemo(() => {
    const capacity = snapshot.room.partyCapacity ?? null;
    return callCapacityAdvice({
      uplinkBps: capacity?.uplinkBps ?? null,
      perGuestBps: capacity?.perGuestBps ?? 1_500_000,
      guestCount: callRoster.filter((member) => member.role === "GUEST").length,
      cameraBps: snapshot.call.camera.targetBitrateBps,
      measured: capacity?.measured ?? false,
    });
  }, [
    snapshot.room.partyCapacity,
    snapshot.call.camera.targetBitrateBps,
    callRoster,
  ]);
  const callUplinkMeasured = snapshot.room.partyCapacity?.measured ?? false;
  // Video is gated by the party's own capacity model. A snapshot with no
  // capacity field at all keeps the two-person call it had — but absence of the
  // field does not vouch for a group, whose fan-out is the host's uplink, so a
  // group waits for it and starts on voice. The microphone is never gated here.
  const effectiveCameraEnabled = partyCameraAllowed({
    localCameraEnabled,
    capacityKnown: snapshot.room.partyCapacity != null,
    advice: callCapacity,
  });
  const isComposing = chatVisibility.manualOpen;
  const isHistoryOpen = isChatOverlayOpen(chatVisibility);
  // The history panel renders unless its 5 s auto-hide has dismissed it
  // (#2) — the compose bar is unaffected and stays for typing.
  const isHistoryVisible = isHistoryOpen && !chatVisibility.historyDismissed;

  // AUD-16: the movie has finished and the room has ended (backend truth since
  // AUD-03). Every end-of-media decision below is derived from this one value
  // through the pure helpers in `cinemaEndState`, so the behaviour is testable
  // without a DOM (the repo has no component-rendering test environment).
  const movieEnded = isMovieEnded(snapshot.sync.roomState);
  const syncIndicator = syncIndicatorFor(snapshot.sync.roomState);
  const showBufferingOverlay = shouldShowBufferingOverlay({
    roomState: snapshot.sync.roomState,
    strictSyncPaused: snapshot.sync.strictSyncPaused,
    bufferingParticipant: snapshot.buffer.bufferingParticipant,
  });

  // The chat toggle ("c" and the dock button): open chat, or — when chat
  // is already open — re-summon an auto-hidden history panel before
  // closing anything (so a 5 s auto-hide is not a dead end).
  const toggleChatVisibility = useCallback(
    (current: ChatOverlayVisibility): ChatOverlayVisibility => {
      if (!current.manualOpen) {
        return openChatManually();
      }
      return current.historyDismissed ? { ...current, historyDismissed: false } : closedChatOverlay;
    },
    [],
  );

  const encodedDraftLength = useMemo(() => new TextEncoder().encode(draft).length, [draft]);
  const isDraftTooLong = encodedDraftLength > chatBodyLimitBytes;

  useEffect(() => {
    if (snapshot.provider.mode !== "LOCAL_PERFECT" || localMediaId == null) {
      return;
    }
    const frame = movieFrameRef.current;
    if (!frame) {
      return;
    }
    let attached = false;
    const updateSurface = () => {
      const rect = frame.getBoundingClientRect();
      setMovieHeightPx(rect.height);
      const bounds = { x: rect.x, y: rect.y, width: rect.width, height: rect.height };
      const request = attached
        ? resizeNativeVideoSurface(bounds)
        : attachNativeVideoSurface(bounds);
      attached = true;
      void request.then(onSnapshot).catch((error: unknown) => {
        // A failed surface update is retried on the next observer tick, so it
        // is logged rather than surfaced — but it is no longer silently
        // treated as "nothing happened".
        console.error("native video surface update failed", error);
      });
    };
    updateSurface();
    const observer = new ResizeObserver(updateSurface);
    observer.observe(frame);
    return () => {
      observer.disconnect();
      // The detach resets the player's mpv contexts (the media is
      // remembered); the returned snapshot keeps AppShell in sync so a
      // later re-attach — StrictMode remount, re-entering Cinema — is a
      // clean handoff instead of "cannot move to another native surface".
      void detachNativeVideoSurface()
        .then(onSnapshot)
        .catch((error: unknown) => {
          // Best-effort cleanup on unmount: the surface is going away either
          // way, so this is logged rather than surfaced.
          console.error("detach_native_video_surface failed", error);
        });
    };
  }, [localMediaId, onSnapshot, snapshot.provider.mode]);

  useEffect(() => {
    if (isComposing || isHistoryOpen || isPrivacyMode) {
      setControlsVisible(true);
      return;
    }
    if (!controlsVisible) {
      return;
    }

    controlsTimer.current = window.setTimeout(() => {
      setControlsVisible(false);
    }, 3_200);

    return () => {
      if (controlsTimer.current != null) {
        window.clearTimeout(controlsTimer.current);
        controlsTimer.current = null;
      }
    };
  }, [isComposing, isHistoryOpen, isPrivacyMode, controlsVisible]);

  useEffect(() => {
    const nextLength = snapshot.chat.length;
    const hasNewMessage = nextLength > previousChatLength.current;
    previousChatLength.current = nextLength;

    if (!hasNewMessage || chatVisibility.manualOpen) {
      return;
    }

    // While social UI is suppressed (Ghost/Privacy), a message never
    // reveals the overlay — the unread flag alone survives the mode, so
    // the chat button badge tells the user once it ends.
    if (isGhostMode || isPrivacyMode) {
      setHasUnreadChat(true);
      return;
    }

    // §35: the message renders as a lower-third ephemeral bubble. The
    // unread badge persists until the user opens the history manually.
    setHasUnreadChat(true);
    setBubbleQueue((current) =>
      enqueueChatBubble(
        current,
        snapshot.chat[snapshot.chat.length - 1] ?? { id: "unknown", sender: "Peer", body: "" },
        Date.now(),
      ),
    );
  }, [chatVisibility.manualOpen, isGhostMode, isPrivacyMode, snapshot.chat.length, snapshot.chat]);

  // Ghost/Privacy entry-exit bookkeeping. The chat visibility is captured
  // as it was *before* the mode hid it, so ending the mode can put the
  // prior UI state back. The call tile lives in AppShell session state
  // and is only visually hidden by the `social-hidden` class, so its
  // position/visibility needs no manual restore. Devices are governed by
  // the backend: Ghost never touches them; Privacy disables both and
  // never re-enables on exit.
  const isSocialHiddenMode = isGhostMode || isPrivacyMode;
  useEffect(() => {
    if (isSocialHiddenMode) {
      if (ghostUiSnapshotRef.current == null) {
        ghostUiSnapshotRef.current = captureGhostUiSnapshot(chatVisibility);
      }
      // Hide the chat immediately (the CSS class hides everything else);
      // lingering bubbles are pruned by their own lifetimes.
      setChatVisibility(closedChatOverlay);
      return;
    }

    const snapshotToRestore = ghostUiSnapshotRef.current;
    ghostUiSnapshotRef.current = null;
    if (snapshotToRestore == null) {
      return;
    }
    setChatVisibility(restoreGhostUiSnapshot(snapshotToRestore));
    // `chatVisibility` and the timer refs are read only on the mode
    // transition itself; re-running on every chat keystroke would
    // re-capture mid-mode state.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [isSocialHiddenMode]);

  // §Reactions: an open tray auto-hides after 5s so the movie stays
  // visually dominant, and Ghost/Privacy close it outright — the modes
  // hide every social affordance (PRD §4), and the floating reactions
  // layer is already suppressed by `social-hidden`.
  useEffect(() => {
    if (!reactionTrayOpen) {
      return undefined;
    }
    if (isSocialHiddenMode) {
      setReactionTrayOpen(false);
      return undefined;
    }
    const timer = window.setTimeout(() => {
      setReactionTrayOpen(false);
    }, 5_000);
    return () => {
      window.clearTimeout(timer);
    };
  }, [reactionTrayOpen, isSocialHiddenMode]);

  const revealControls = (event?: MouseEvent<HTMLElement>) => {
    setControlsVisible(true);
    if (event && !prefersReducedMotion) {
      const bounds = event.currentTarget.getBoundingClientRect();
      event.currentTarget.style.setProperty(
        "--cinema-pointer-x",
        `${String(event.clientX - bounds.left)}px`,
      );
      event.currentTarget.style.setProperty(
        "--cinema-pointer-y",
        `${String(event.clientY - bounds.top)}px`,
      );
    }
  };

  // ── real cross-device group call ─────────────────────────────
  //
  // Lifecycle effect: starts the peer MESH (one RTCPeerConnection per seated
  // member) for one call configuration. The key excludes camera/mic toggles
  // (PRD §41 keeps those local-only: track.enabled, no renegotiation) and
  // excludes the roster itself — membership changes are reconciled into the
  // live mesh below, so removing one member does not restart everyone's call.
  // Mode change or privacy tears every pair down.
  useEffect(() => {
    const nextKey = `${callMode}:${isHost ? "HOST" : "GUEST"}:${String(isPrivacyMode)}`;
    // A call session needs someone to call. Solo preview (no peer in the
    // room yet) must not acquire camera/mic or publish an offer — the
    // acquisition failure would surface a scary "Call unavailable" toast
    // over a preview that is about the MOVIE, not the call. The CallTile
    // keeps its honest "Peer / Away" placeholder; the real session starts
    // the moment the peer actually joins (participants gains the peer).
    if (callMode === "OFF" || isPrivacyMode || remoteCallMemberCount === 0) {
      callSessionKey.current = "";
      callSessionRef.current?.close();
      callSessionRef.current = null;
      callSessionStartingRef.current = false;
      setCallSessionLive(false);
      setCallLocalStream(null);
      setCallPeers([]);
      return;
    }
    if (callSessionKey.current === nextKey) {
      return;
    }

    callSessionKey.current = nextKey;
    callSessionRef.current?.close();
    callSessionRef.current = null;
    setCallSessionLive(false);
    setCallLocalStream(null);
    setCallPeers([]);
    // Hold the signal cursor from the current list length: everything
    // already in the list belongs to the previous exchange. Signals
    // arriving while THIS session is starting must apply to it, so the
    // cursor effect must not advance past this base until the session is
    // live.
    callSignalCursorRef.current = snapshot.callSignals.length;
    callSessionStartingRef.current = true;

    if (isCallLoopbackSelfTestEnabled()) {
      // Dev diagnostic path (localhost + explicit opt-in flag): the legacy
      // two-connection loopback self-test, unchanged. No live session
      // exists, so release the startup hold immediately.
      callSessionStartingRef.current = false;
      const controller = new AbortController();
      void runLocalPeerConnectionLoopback(
        callMode,
        localCameraEnabled,
        localMicrophoneEnabled,
        async (signal) => {
          const next = await submitCallSignal(signal);
          onSnapshot(next);
        },
        controller.signal,
      ).then((result) => {
        if (controller.signal.aborted) {
          return;
        }
        if (!result.connected) {
          setPrivacyNotice(
            result.status === "unavailable"
              ? `Call unavailable${result.errorCode ? ` (${result.errorCode})` : ""}.`
              : "Call degraded. Movie playback remains prioritized.",
          );
        }
      });
      return () => {
        controller.abort();
      };
    }

    let cancelled = false;
    // F30: the single scheduled retry timer, cleared with the effect.
    let retryTimer: number | null = null;
    // M27B: teardown aborts an initial getUserMedia that is still in flight,
    // so its tracks are released the moment they arrive instead of leaking a
    // live capture after the room or call is gone.
    const captureAbort = new AbortController();
    void startPeerMesh({
      selfId: selfDeviceId,
      role: isHost ? "HOST" : "GUEST",
      mode: callMode,
      cameraEnabled: effectiveCameraEnabled,
      microphoneEnabled: localMicrophoneEnabled,
      preferences: readCallDevicePreferences(window.localStorage),
      signal: captureAbort.signal,
      onSignal: (toDeviceId, signal) => {
        void (async () => {
          const next = await submitCallSignal(signal, toDeviceId);
          onSnapshot(next);
        })();
      },
      onPeersChange: () => {
        const mesh = callSessionRef.current;
        if (!mesh) {
          return;
        }
        setCallPeers(mesh.peers());
        const failed = mesh.peers().find((entry) => entry.state === "failed");
        if (failed && !cancelled) {
          // Explicit fallback: one pair failed, the party and the movie do not.
          setPrivacyNotice(
            `Call with ${nameOfDevice(failed.deviceId)} failed${
              failed.errorCode ? ` (${failed.errorCode})` : ""
            }. The rest of the party continues; movie playback is unaffected.`,
          );
        }
      },
      onLocalCaptureChange: (media) => {
        if (cancelled) {
          return;
        }
        if (!media.usedRealMedia && media.mediaErrorCode) {
          setPrivacyNotice(
            media.mediaErrorCode === "MP-CALL-011"
              ? "Camera/microphone permission denied. Voice/video call is off; movie playback is unaffected."
              : `Call unavailable (${media.mediaErrorCode}). Movie playback remains prioritized.`,
          );
        } else if (media.deviceFallback) {
          // The stored device outlived its hardware: say which device is
          // actually capturing instead of showing the vanished one as chosen.
          writeCallDevicePreferences(
            window.localStorage,
            readCallDevicePreferences(window.localStorage),
          );
          setPrivacyNotice(
            "Your saved call device is not connected. Using the system default device.",
          );
        }
      },
    })
      .then((mesh) => {
        if (cancelled) {
          mesh.close();
          return;
        }
        callSessionRef.current = mesh;
        // A successful start clears the retry budget, so a later genuine
        // failure (F30) can retry again rather than being refused for good.
        callRetryCountRef.current = 0;
        setCallSessionLive(true);
        // Startup is complete: the next signal-cursor run may advance
        // freely; entries at/before the base were skipped on purpose.
        callSessionStartingRef.current = false;
        setCallLocalStream(mesh.localStream);
        mesh.reconcile(
          callRoster.map((member) => ({
            deviceId: member.deviceId,
            role: member.role,
          })),
        );
        setCallPeers(mesh.peers());
      })
      .catch((error: unknown) => {
        if (cancelled) {
          return;
        }
        callSessionStartingRef.current = false;
        setCallSessionLive(false);
        // F30: clear the key so this attempt is no longer treated as "already
        // tried", then retry once. Any duplicate attempt is prevented by the
        // effect's own teardown (it closes the previous session and clears the
        // refs before starting), so a retry cannot stack connections or tracks.
        callSessionKey.current = "";
        if (callRetryCountRef.current < CALL_START_MAX_RETRIES) {
          callRetryCountRef.current += 1;
          retryTimer = window.setTimeout(() => {
            setCallRetryNonce((nonce) => nonce + 1);
          }, CALL_START_RETRY_DELAY_MS);
        }
        const errorCode =
          typeof error === "object" && error !== null && "errorCode" in error
            ? String(error.errorCode)
            : "MP-CALL-015";
        setPrivacyNotice(`Call unavailable (${errorCode}). Movie playback remains prioritized.`);
      });

    return () => {
      cancelled = true;
      callSessionStartingRef.current = false;
      captureAbort.abort();
      if (retryTimer != null) {
        window.clearTimeout(retryTimer);
      }
      setCallSessionLive(false);
      callSessionRef.current?.close();
      callSessionRef.current = null;
    };
    // onSnapshot is a stable AppShell callback; the deps are the session
    // identity (and whether anyone is left to call). The roster itself is
    // reconciled in its own effect so membership changes do not restart every
    // pair. localCameraEnabled/localMicrophoneEnabled are read at start
    // (initial track.enabled), then toggles stay local. callRetryNonce is
    // F30's single scheduled retry.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [callMode, isHost, isPrivacyMode, remoteCallMemberCount > 0, callRetryNonce]);

  // Roster reconciliation: a member joining opens exactly its pair; a member
  // removed (host-only removal, or one that left) closes exactly its pair and
  // leaves everyone else connected and in sync.
  useEffect(() => {
    const mesh = callSessionRef.current;
    if (!mesh || !callSessionLive) {
      return;
    }
    mesh.reconcile(
      callRoster.map((member) => ({ deviceId: member.deviceId, role: member.role })),
    );
    setCallPeers(mesh.peers());
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [callRosterKey, callSessionLive]);

  // Per-pair measurement: bandwidth, encoder share and loss, so the overlay can
  // show what an actual connection is doing instead of what it should be.
  useEffect(() => {
    if (!callSessionLive) {
      return;
    }
    const timer = window.setInterval(() => {
      void (async () => {
        const mesh = callSessionRef.current;
        if (!mesh) {
          return;
        }
        await mesh.sampleStats();
        setCallPeers(mesh.peers());
      })();
    }, callStatsSampleMs);
    return () => {
      window.clearInterval(timer);
    };
  }, [callSessionLive]);

  // Device changes (M8A): the picker writes the choice and fires a window
  // event; the OS also reports plug/unplug as `devicechange`. Either way the
  // live call swaps the device through the existing sender — no re-negotiation
  // — and a device that vanished falls back to the system default with a
  // notice, rather than a dead camera behind an enabled toggle.
  useEffect(() => {
    const applyPreferences = (next: CallDevicePreferences) => {
      writeCallDevicePreferences(window.localStorage, next);
      const mesh = callSessionRef.current;
      if (mesh) {
        void mesh.setPreferences(next);
      }
    };

    const onSelectionChanged = (event: Event) => {
      const detail = (event as CustomEvent<CallDevicePreferences | undefined>).detail;
      if (detail) {
        applyPreferences(detail);
        return;
      }
      void reconcile();
    };

    const reconcile = async () => {
      const stored = readCallDevicePreferences(window.localStorage);
      const inventory = await enumerateCallDevices();
      const resolved = resolveCallDevicePreferences(stored, inventory);
      if (resolved.missing.length === 0) {
        return;
      }
      applyPreferences(resolved.preferences);
      setPrivacyNotice("Your saved call device is not connected. Using the system default device.");
    };

    const onDeviceChange = () => {
      void reconcile();
    };

    const runtimeNavigator = navigator as { mediaDevices?: MediaDevices };
    runtimeNavigator.mediaDevices?.addEventListener("devicechange", onDeviceChange);
    window.addEventListener(CALL_DEVICES_CHANGED_EVENT, onSelectionChanged);
    return () => {
      runtimeNavigator.mediaDevices?.removeEventListener("devicechange", onDeviceChange);
      window.removeEventListener(CALL_DEVICES_CHANGED_EVENT, onSelectionChanged);
    };
  }, [setPrivacyNotice]);

  // Signal cursor effect: routes every peer-originated signal from the
  // snapshot to the pair that produced it. The cursor is snapshot-index-based
  // — never timestamps (submit uses host_time_us, receive uses
  // quic::monotonic_us — mixed clock domains) and never string equality (a
  // renegotiation legitimately repeats a signal type). A SHRINK means
  // set_call_mode cleared the list and the cursor resets with it.
  //
  // M19C: the sender is what picks the connection. A signal whose sender is
  // not seated (or cannot be attributed) is never applied — the mesh would
  // have no connection to put it on, and guessing one is how SDP ends up on
  // the wrong peer.
  useEffect(() => {
    const cursor = callSignalCursorRef.current;
    const signals = snapshot.callSignals;
    const mesh = callSessionRef.current;

    if (signals.length < cursor) {
      // The backend cleared the list (mode change): start over.
      callSignalCursorRef.current = 0;
      return;
    }
    if (!mesh) {
      // No live session (off/privacy/still starting): keep the cursor
      // pinned to the list so stale signals never replay into a future
      // session — EXCEPT hold during session startup, when the cursor
      // must not advance past signals the fresh session needs (the
      // lifecycle effect pinned it at session start).
      if (callSessionStartingRef.current) {
        return;
      }
      callSignalCursorRef.current = signals.length;
      return;
    }

    const fresh = signals.slice(cursor);
    callSignalCursorRef.current = signals.length;
    // Two-person compatibility: a signal recorded before the sender was
    // stamped belongs to the one other member, which is the only member it
    // could have come from.
    const solePeerId = callRoster.find((member) => member.deviceId !== selfDeviceId)?.deviceId;
    for (const signal of fresh) {
      const fromDeviceId = signal.fromDeviceId ?? solePeerId;
      const signalType = asCallSignalType(signal.signalType);
      if (!fromDeviceId || !signalType) {
        continue;
      }
      mesh.applySignal({
        signalType,
        data: signal.data,
        fromDeviceId,
        createdHostTimeUs: signal.createdHostTimeUs,
      });
    }
    // callSessionLive re-triggers the held-batch flush the moment a
    // starting session goes live (callSignals alone would not change).
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [snapshot.callSignals, callSessionLive]);

  // Local media toggle sync (PRD §41): camera/mic toggles are LOCAL-ONLY
  // track.enabled flips — they never renegotiate the wire. The session
  // reads the enabled state at start (initial track.enabled in
  // acquireRealCallMedia); every later change must be pushed to the live
  // session's tracks or the remote peer keeps receiving stale media (the
  // backend state update only drives the remote INDICATOR, not media).
  // callSessionLive re-runs this at session start so the fresh session
  // immediately reflects any toggle made while it was starting.
  useEffect(() => {
    callSessionRef.current?.setLocalTracksEnabled(
      effectiveCameraEnabled,
      localMicrophoneEnabled,
    );
  }, [localCameraEnabled, localMicrophoneEnabled, effectiveCameraEnabled, callSessionLive]);

  // (PRD §41 movie-first): the Rust ladder rewrites the camera
  // tier under network pressure; apply it to the LIVE session's sender
  // (encoder caps + track constraints — no SDP renegotiation). Keyed on
  // the full tier parameter set so re-renders with an unchanged tier
  // never re-apply constraints.
  const cameraTierParams = [
    snapshot.call.camera.tier,
    snapshot.call.camera.width,
    snapshot.call.camera.height,
    snapshot.call.camera.fps,
    snapshot.call.camera.targetBitrateBps,
  ].join(":");
  useEffect(() => {
    if (!callSessionLive) {
      return;
    }
    void (async () => {
      await callSessionRef.current?.applyCameraTier(snapshot.call.camera);
    })();    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [cameraTierParams, callSessionLive]);

  // once-per-event degradation notice from the backend ladder
  // ("Camera quality reduced to protect movie playback"). Displayed via
  // the existing cinematic notice surface; auto-clears like other
  // transient notices. The backend clears it on upgrade; this side only
  // shows what the snapshot carries.
  useEffect(() => {
    if (snapshot.call.cameraNotice) {
      setPrivacyNotice(snapshot.call.cameraNotice);
      const timer = window.setTimeout(() => {
        setPrivacyNotice("");
      }, cameraNoticeMs);
      return () => {
        window.clearTimeout(timer);
      };
    }
    return undefined;
  }, [snapshot.call.cameraNotice]);

  /**
   * Surfaces a failed control action through the existing cinematic notice
   * surface, so a button that could not do its job says so instead of looking
   * like it did nothing. Auto-clears like the other transient notices, and only
   * if the same message is still showing (a newer notice is left alone).
   */
  const showControlNotice = (message: string) => {
    setPrivacyNotice(message);
    window.setTimeout(() => {
      setPrivacyNotice((current) => (current === message ? "" : current));
    }, controlNoticeMs);
  };

  useEffect(() => {
    let noticeTimeout: number | undefined;
    const showNotice = (message: string, durationMs: number) => {
      setPrivacyNotice(message);
      window.clearTimeout(noticeTimeout);
      noticeTimeout = window.setTimeout(() => {
        setPrivacyNotice("");
      }, durationMs);
    };

    const handleKeyDown = (event: KeyboardEvent) => {
      const target = event.target;
      const isTextInput =
        target instanceof HTMLInputElement ||
        target instanceof HTMLTextAreaElement ||
        target instanceof HTMLSelectElement;

      // M9A: the dock is `inert` while idle, so Tab alone would find nothing.
      // Any key from the movie surface wakes it, which keeps the keyboard
      // route into Play / Seek / Chat intact without a visible button.
      if (!isTextInput) {
        setControlsVisible(true);
      }

      if (event.key === "Escape") {
        setChatVisibility(closedChatOverlay);
        return;
      }

      if ((event.metaKey || event.ctrlKey) && event.shiftKey && event.key.toLowerCase() === "m") {
        event.preventDefault();
        if (isPrivacyMode) {
          showNotice("Privacy Mode is active", ghostNoticeMs);
          return;
        }

        void setGhostMode(!isGhostMode).then((next) => {
          onSnapshot(next);
          showNotice(!isGhostMode ? "Ghost Mode on" : "Ghost Mode off", ghostNoticeMs);
        });
        return;
      }

      if ((event.metaKey || event.ctrlKey) && event.shiftKey && event.key.toLowerCase() === "p") {
        event.preventDefault();
        void setPrivacyMode(!isPrivacyMode).then((next) => {
          onSnapshot(next);
          if (isPrivacyMode) {
            showNotice(
              "Privacy Mode ended. Camera and microphone remain disabled.",
              privacyNoticeMs,
            );
            return;
          }

          showNotice("Privacy Mode on", ghostNoticeMs);
        });
        return;
      }

      if (isTextInput) {
        return;
      }

      // Enter / "c" toggle chat. While Ghost or Privacy Mode hides the
      // social layer, the toggle must not reveal it.
      if (!canToggleChat(isGhostMode || isPrivacyMode)) {
        return;
      }

      if (event.key === "Enter") {
        event.preventDefault();
        setChatVisibility(openChatManually());
      }

      if (event.key.toLowerCase() === "c") {
        event.preventDefault();
        setChatVisibility(toggleChatVisibility);
      }
    };

    window.addEventListener("keydown", handleKeyDown);

    return () => {
      window.removeEventListener("keydown", handleKeyDown);
      window.clearTimeout(noticeTimeout);
    };
  }, [isGhostMode, isPrivacyMode, onSnapshot, toggleChatVisibility]);

  const sendMessage = (event: SyntheticEvent<HTMLFormElement>) => {
    event.preventDefault();

    if (draft.trim().length === 0 || isDraftTooLong) {
      return;
    }

    const sentBody = draft.trim();
    void sendChatMessage(sentBody).then((next) => {
      previousChatLength.current = next.chat.length;
      onSnapshot(next);
      setDraft("");
      // §34/§35: the sender must SEE where the message went. The
      // incoming-message effect skips while the compose bar is open
      // (manualOpen), so the sender's own words would otherwise vanish
      // until they opened history. Echo the sent message as a lower-third
      // ephemeral bubble — same surface the peer's messages use.
      const lastMessage = next.chat[next.chat.length - 1];
      if (lastMessage != null && lastMessage.body === sentBody) {
        setBubbleQueue((current) => enqueueChatBubble(current, lastMessage, Date.now()));
      }
    });
  };

  const sendReaction = (reaction: string) => {
    if (isGhostMode) {
      return;
    }

    setReactionWarning("");
    void sendBackendReaction(reaction).then(
      (next) => {
        onSnapshot(next);
      },
      () => {
        // The backend drops a reaction over the rate limit; that rejection is
        // still the "limit reached" signal (the old `if (next)` branch never
        // fired, because a failed command resolved to null only on IPC failure).
        setReactionWarning("Reaction limit reached");
      },
    );
  };

  // F7: the reconnect-dismissal latch is scoped to one disconnect episode.
  // It used to be cleared only by "Continue without guest", so once dismissed
  // it stayed dismissed and every later disconnect showed no overlay at all.
  // Clearing it the moment the room leaves RECONNECTING gives the next
  // episode its own overlay, while holding it mid-episode prevents duplicates.
  useEffect(() => {
    setReconnectDismissed((current) => reconnectLatchAfter(snapshot.sync.roomState, current));
  }, [snapshot.sync.roomState]);

  // M16: the saved subtitle style only reaches the picture once libmpv is
  // running the movie. Apply it on the first PLAYING of the session; the
  // settings panel applies later changes directly while playback is live.
  useEffect(() => {
    if (subtitleStyleApplied.current || snapshot.player.state !== "PLAYING") {
      return;
    }
    subtitleStyleApplied.current = true;
    const { subtitleStyle } = loadPersonalization();
    void setPlaybackSubtitleStyle(subtitleStyle).catch((error: unknown) => {
      console.error("set_playback_subtitle_style failed", error);
    });
  }, [snapshot.player.state]);

  const youtube = snapshot.providerContent?.selection?.provider === "youtube";
  const controls = (
    <CinemaControls
      visible={youtube || controlsVisible}
      isPlaying={snapshot.sync.roomState === "PLAYING"}
      // AUD-16: an ended room disables play/pause/seek rather than offering
      // an action it would refuse. The dock's own `disabled` attribute is
      // what stops the handler firing; the `playbackToggleAction` guard
      // above is the second line of defence.
      playbackDisabled={!playbackControlsEnabled(snapshot.sync.roomState)}
      currentMs={snapshot.player.positionMs}
      durationMs={snapshot.player.durationMs}
      onSeekRelative={(deltaMs) => {
        void seekRelative(deltaMs)
          .then(onSnapshot)
          .catch((error: unknown) => {
            console.error("seek failed", error);
            showControlNotice("Movie Party could not seek.");
          });
      }}
      onTogglePlayback={() => {
        // AUD-16: at ENDED there is no correct action. Returning here is
        // what stops this control calling `resumePlayback` -> `host_play`
        // on an ended room (the button is also `disabled`, so this is the
        // second of two guards). No replay is invented.
        const action = playbackToggleAction(snapshot.sync.roomState);
        if (action === "NONE") {
          return;
        }
        const command = action === "PAUSE" ? pausePlayback : resumePlayback;
        void command()
          .then(onSnapshot)
          .catch((error: unknown) => {
            console.error("playback toggle failed", error);
            showControlNotice("Movie Party could not change playback.");
          });
      }}
      microphoneEnabled={localMicrophoneEnabled}
      onToggleMicrophone={() => {
        const nextEnabled = !localMicrophoneEnabled;
        setMicrophoneManuallyEnabled(nextEnabled);
        if (snapshotMicrophoneEnabled === nextEnabled) {
          return;
        }
        void setMicrophoneEnabled(nextEnabled)
          .then(onSnapshot)
          .catch((error: unknown) => {
            console.error("set_microphone_enabled failed", error);
            showControlNotice("Movie Party could not change the microphone.");
          });
      }}
      cameraEnabled={localCameraEnabled}
      onToggleCamera={() => {
        const nextEnabled = !localCameraEnabled;
        setCameraManuallyEnabled(nextEnabled);
        if (snapshotCameraEnabled === nextEnabled) {
          return;
        }
        void setCameraEnabled(nextEnabled)
          .then(onSnapshot)
          .catch((error: unknown) => {
            console.error("set_camera_enabled failed", error);
            showControlNotice("Movie Party could not change the camera.");
          });
      }}
      chatOpen={isComposing || isHistoryOpen}
      hasUnreadChat={hasUnreadChat}
      onToggleChat={() => {
        // If the composer is up but the history panel has
        // auto-hidden, re-summon the panel instead of closing chat.
        if (isComposing) {
          setChatVisibility(toggleChatVisibility);
          return;
        }
        setHasUnreadChat(false);
        setChatVisibility(openChatManually());
      }}
      onSendReaction={() => {
        // The dock emoji TOGGLES the tray (it no longer fires a
        // blind 👏): open → pick a reaction, close → movie surface
        // is clean. The tray auto-hides 5s after opening.
        setReactionTrayOpen((current) => !current);
      }}
      reactionTrayOpen={reactionTrayOpen}
      isHost={isHost}
      socialControlsHidden={isGhostMode || isPrivacyMode}
      callTileHidden={callTileSession.isHidden}
      onShowCallTile={() => {
        // Toggle: the floating video tile hides from the dock (the
        // tile itself no longer carries a close button — see #4).
        onCallTileSessionChange({
          ...callTileSession,
          isHidden: !callTileSession.isHidden,
        });
      }}
      sharedControls={sharedControls}
      onToggleSharedControls={() => {
        void setSharedControls(!sharedControls)
          .then(onSnapshot)
          .catch((error: unknown) => {
            console.error("set_shared_controls failed", error);
            showControlNotice("Movie Party could not change who can control playback.");
          });
      }}
      onLeave={onLeave}
    />
  );
  const handleRemoveMember = (deviceId: string) => {
    setGroupRosterError(null);
    setRemovingDeviceId(deviceId);
    void removePartyMember(deviceId)
      .then((next) => {
        onSnapshot(next);
      })
      .catch((removeError: unknown) => {
        console.error("remove_party_member failed", removeError);
        setGroupRosterError(
          removeError instanceof Error ? removeError.message : "That person could not be removed.",
        );
      })
      .finally(() => {
        setRemovingDeviceId(null);
      });
  };

  return (
    <main className={`cinema-shell ${youtube ? "youtube-cinema" : ""}`} aria-label="Cinema mode">
      <SilkBackground variant="dim" />
      {youtube && (
        <div className="youtube-stage">
          {snapshot.youtube?.enabled && <YoutubeSlot />}
          <YoutubePanel snapshot={snapshot} onSnapshot={onSnapshot} />
        </div>
      )}
      <section
        className={[
          "movie-surface",
          isGhostMode || isPrivacyMode ? "social-hidden" : "",
          controlsVisible ? "controls-visible" : "controls-idle",
        ]
          .filter(Boolean)
          .join(" ")}
        aria-label="Movie"
        onMouseMove={revealControls}
        onFocus={() => {
          revealControls();
        }}
      >
        <div className="cinema-dot-grid" aria-hidden="true" />
        <div
          ref={movieFrameRef}
          className={`${youtube ? "youtube-hidden-frame" : ""} movie-frame ${snapshot.player.presentation.mode === "EMBEDDED_NATIVE" ? "native-video-active" : ""}`}
        >
          <div className="movie-light" />
          {/* AUD-16: once the film is over this block must not claim "Now
              screening" — a direct contradiction of the finished card. The
              frame itself stays; only the status text steps aside. */}
          {movieEnded ? null : (
            <div className="movie-prep-state" aria-live="polite">
              <span className="movie-prep-kicker">
                {playerHasFailed
                  ? "Playback unavailable"
                  : playerIsPreparing
                    ? "Preparing playback"
                    : "Now screening"}
              </span>
              <h1>{movieTitle}</h1>
              {playerHasFailed ? (
                <p>The local player reported an error. Playback is paused for the room.</p>
              ) : playerIsPreparing ? (
                <p>Setting up the local player and synchronizing the room.</p>
              ) : null}
            </div>
          )}
          <span className="player-position">
            {formatMs(snapshot.player.positionMs)}
            {snapshot.player.durationMs != null ? ` / ${formatMs(snapshot.player.durationMs)}` : ""}
            {snapshot.player.state === "BUFFERING" && " (Buffering...)"}
            {snapshot.player.errorMessage && (
              <span className="player-error">{snapshot.player.errorMessage}</span>
            )}
          </span>
        </div>
        {/* AUD-16: an ended room is not synchronizing anything, so the
            indicator is omitted rather than falling into its "not playing"
            branch and reading "Syncing". */}
        {syncIndicator === "NONE" ? null : (
          <div className="sync-indicator" aria-live="polite">
            <span aria-hidden="true" />
            {syncIndicator === "IN_SYNC" ? (
              <StatusIndicator state="sync" label="In sync" showLabel={false} />
            ) : (
              <StatusIndicator state="waiting" label="Syncing" showLabel={false} />
            )}
          </div>
        )}
        <CallTile
          peerName={focusedCallMember?.displayName ?? peerName}
          remoteCameraEnabled={
            focusedCallMember?.cameraEnabled ?? peer?.cameraEnabled ?? false
          }
          remoteMicrophoneEnabled={
            focusedCallMember?.microphoneEnabled ?? peer?.microphoneEnabled ?? false
          }
          remoteConnected={
            focusedCallPeer ? focusedCallPeer.state === "connected" : (peer?.connected ?? false)
          }
          remoteStream={focusedCallPeer ? focusedCallPeer.stream : null}
          localStream={callLocalStream}
          session={callTileSession}
          onSessionChange={onCallTileSessionChange}
          callMode={callMode}
          reservedBottomPx={CINEMA_DOCK_RESERVED_BOTTOM_PX}
        />
        {callPeers.length > 1 ? (
          <GroupCallStrip
            members={groupCallMembers}
            localStream={callLocalStream}
            selfName={
              callRoster.find((member) => member.deviceId === selfDeviceId)?.displayName ?? "You"
            }
            localCameraEnabled={localCameraEnabled}
            localMicrophoneEnabled={localMicrophoneEnabled}
            focusedDeviceId={focusedCallPeer?.deviceId ?? null}
            onFocus={setFocusedCallDeviceId}
            collapsed={callStripCollapsed}
            onToggleCollapsed={() => {
              setCallStripCollapsed((collapsed) => !collapsed);
            }}
            capacityNote={
              snapshot.room.partyCapacity == null
                ? null
                : callCapacityNote(callCapacity, callUplinkMeasured)
            }
          />
        ) : null}
        <ChatBubbles
          queue={bubbleQueue}
          movieHeightPx={movieHeightPx}
          // M16: a subtitle is on screen when libmpv has one selected. The
          // bubble zone steps aside for the real selection instead of a
          // hardcoded `false`.
          subtitlesActive={localTracks?.selectedSubtitle != null}
          subtitleFontScale={subtitleFontScale}
          subtitlePosition={subtitlePosition}
          onQueueChange={setBubbleQueue}
        />
        {isComposing ? (
          <ChatCompose
            draft={draft}
            isDraftTooLong={isDraftTooLong}
            onDraftChange={setDraft}
            onSubmit={sendMessage}
            onClose={() => {
              setChatVisibility((current) => ({ ...current, manualOpen: false }));
            }}
          />
        ) : null}
        {isHistoryVisible ? (
          <ChatHistoryCard
            snapshot={snapshot}
            onClose={() => {
              // The panel's X and its 5 s auto-hide both dismiss ONLY
              // the history — the composer stays open for typing.
              setChatVisibility((current) => ({
                ...current,
                historyDismissed: true,
              }));
            }}
          />
        ) : null}
        <FloatingReactions reactions={snapshot.reactions.slice(-4)} />
        {/* AUD-16: the buffering overlay is suppressed once the film is over.
            ADV-05 stopped the backend setting `strict_sync_paused` at ENDED,
            but `bufferingParticipant` is a second, independent input that can
            still be set as the credits roll — so the flag alone was not
            enough to keep this overlay off the end of the movie. */}
        {showBufferingOverlay ? (
          <BufferingOverlay
            bufferingParticipant={snapshot.buffer.bufferingParticipant}
            peerName={peerName}
            percent={snapshot.buffer.percent}
            strictSyncPaused={snapshot.sync.strictSyncPaused}
          />
        ) : null}
        {/* AUD-16: the finished card. The final frame stays visible behind it
            (this does not cover the frame), and it offers exactly one action. */}
        {movieEnded ? (
          <MovieFinishedOverlay
            onBackToLobby={() => {
              // The same `back_to_lobby` retreat the Ready Check and the
              // media-missing screen use: it retracts readiness, clears any
              // pending countdown and returns `screen` to LOBBY, which unmounts
              // Cinema and runs the existing native-surface detach. Deliberately
              // not `onLeave` — that raises the destructive Leave / End-for-
              // everyone confirmation behind a non-destructive label (F14).
              void backToLobby()
                .then(onSnapshot)
                .catch((error: unknown) => {
                  console.error("back_to_lobby failed", error);
                  showControlNotice("Movie Party could not return to the lobby.");
                });
            }}
          />
        ) : null}
        {snapshot.error != null && snapshot.error.startsWith("MP-MEDIA-002") ? (
          <ErrorScreenView
            code={extractMpCode(snapshot.error)}
            message="The movie file moved or was renamed on this device."
            actions={[
              {
                label: "Locate the file",
                onClick: () => {
                  void pickMediaFile().then((path) => {
                    if (path == null) {
                      return;
                    }
                    void createLocalParty(path)
                      .then(onSnapshot)
                      .catch((error: unknown) => {
                        console.error("create_local_party failed", error);
                        showControlNotice("Movie Party could not start that party.");
                      });
                  });
                },
              },
            ]}
            technicalDetails={snapshot.error}
            onDismiss={() => {
              // F14: the button reads "Back to lobby", so it must actually go
              // back to the lobby. It used to call `onLeave`, which raised the
              // Leave / End-for-everyone confirmation — a destructive action
              // behind a non-destructive label. `back_to_lobby` is the same
              // retreat the Ready Check uses: it retracts readiness, clears any
              // pending countdown and returns the room to the lobby without
              // ending the party.
              void backToLobby()
                .then(onSnapshot)
                .catch((error: unknown) => {
                  console.error("back_to_lobby failed", error);
                  showControlNotice("Movie Party could not return to the lobby.");
                });
            }}
          />
        ) : null}
        <ReconnectOverlay
          peerName={peerName}
          isReconnecting={snapshot.sync.roomState === "RECONNECTING" && !reconnectDismissed}
          isHost={snapshot.room.role === "HOST"}
          onKeepWaiting={() => {
            setReconnectDismissed(true);
          }}
          onContinueWithoutGuest={() => {
            void continueWithoutGuest()
              .then((next) => {
                setReconnectDismissed(false);
                onSnapshot(next);
              })
              .catch((error: unknown) => {
                console.error("continue_without_guest failed", error);
                showControlNotice("Movie Party could not resume without your guest.");
              });
          }}
        />
        <ProviderStatusOverlay snapshot={snapshot} />
        <GroupRosterOverlay
          participants={snapshot.participants}
          isHost={isHost}
          buffering={snapshot.buffer.bufferingParticipants ?? []}
          bufferingIds={snapshot.buffer.bufferingParticipantIds}
          capacity={snapshot.room.partyCapacity}
          onRemove={isHost ? handleRemoveMember : undefined}
          removingDeviceId={removingDeviceId}
          error={groupRosterError}
        />
        {privacyNotice ? (
          <div className="privacy-toast" role="status" aria-live="polite">
            {privacyNotice}
          </div>
        ) : null}
        {reactionTrayOpen ? (
          <ReactionTray warning={reactionWarning} onSendReaction={sendReaction} />
        ) : null}
        {!youtube && controls}
        {!youtube ? <TrackMenu visible={controlsVisible} onTracksChange={setLocalTracks} /> : null}
      </section>
      {youtube && <footer className="youtube-controls">{controls}</footer>}
    </main>
  );
}

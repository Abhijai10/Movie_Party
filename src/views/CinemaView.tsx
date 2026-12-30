import { DirectVideoLink } from "../components/mp/DirectVideoLink";
import { YoutubeSlot, YoutubePanel } from "../youtube/YoutubePanel";
import { useCallback, useEffect, useMemo, useRef, useState, type SyntheticEvent } from "react";
import { idleRoomCall, type RoomCall } from "../call/useRoomCall";
import {
  pausePlayback,
  attachNativeVideoSurface,
  detachNativeVideoSurface,
  resumePlayback,
  resizeNativeVideoSurface,
  sendReaction as sendBackendReaction,
  seekRelative,
  setSharedControls,
  removePartyMember,
  type AppSnapshot,
} from "../backend/appRuntime";
import { CallTile } from "../overlays/CallTile";
import { GroupCallStrip, type GroupCallMemberView } from "../overlays/GroupCallStrip";
import { receivesLiveTrack, type CallTileSessionState } from "../overlays/callTileState";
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
  setPlaybackDeviceOptions,
  type PlaybackTracks,
} from "../backend/appRuntime";
import { DEFAULT_DEVICE_OPTIONS, loadPersonalization } from "../playback/personalization";
import { ErrorScreenView, extractMpCode } from "./ErrorScreenView";
import {
  isMovieEnded,
  playbackControlsEnabled,
  playbackToggleAction,
  shouldShowBufferingOverlay,
  syncIndicatorFor,
} from "./cinemaEndState";
import { ChatCompose, ChatHistoryCard } from "../components/mp/ChatOverlay";
import { CHAT_BODY_MAX_BYTES } from "../chat/roomChat";
import type { RoomChat } from "../chat/useRoomChat";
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
  chat: RoomChat;
  onLeave: () => void;
  callTileSession: CallTileSessionState;
  call?: RoomCall;
  roomModes?: React.ReactNode;
  onCallTileSessionChange: (next: CallTileSessionState) => void;
};

export function cinemaShortcut(key: string, playback: boolean, social: boolean) {
  switch (key.toLowerCase()) {
    case " ": return playback ? "playback" : null;
    case "arrowleft": return playback ? "back" : null;
    case "arrowright": return playback ? "forward" : null;
    case "m": return social ? "mic" : null;
    case "v": return social ? "camera" : null;
    case "enter": return social ? "compose" : null;
    case "c": return social ? "chat" : null;
    default: return null;
  }
}

const privacyNoticeMs = 2_600;
export function CinemaView({
  snapshot,
  onSnapshot,
  chat,
  onLeave,
  callTileSession,
  call = idleRoomCall,
  roomModes,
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
  const [privacyNotice, setPrivacyNotice] = useState("");
  // §66: measured movie height drives the subtitle-zone bubble offset.
  const [movieHeightPx, setMovieHeightPx] = useState(0);
  // §40: Keep Waiting dismissal for the disconnect decision buttons.
  const [reconnectDismissed, setReconnectDismissed] = useState(false);
  // M19B: host-only removal from the cinema roster overlay.
  const [groupRosterError, setGroupRosterError] = useState<string | null>(null);
  const [removingDeviceId, setRemovingDeviceId] = useState<string | null>(null);
  const [focusedCallDeviceId, setFocusedCallDeviceId] = useState<string | null>(null);
  const [callStripCollapsed, setCallStripCollapsed] = useState(false);
  const prefersReducedMotion = useReducedMotion();
  const controlsTimer = useRef<number | null>(null);
  const controlsDeadline = useRef(0);
  const movieFrameRef = useRef<HTMLDivElement | null>(null);
  const ghostUiSnapshotRef = useRef<GhostUiSnapshot | null>(null);
  const isGhostMode = snapshot.ghostMode;
  const isPrivacyMode = snapshot.privacyMode;
  const isHost = snapshot.room.role === "HOST";
  const sharedControls = snapshot.room.sharedControls;
  const { camera: localCameraEnabled, mic: localMicrophoneEnabled,
    peers: callPeers, localStream: callLocalStream } = call;
  const callMode = snapshot.call.mode;
  const movieTitle = snapshot.directVideo ? (isPrivacyMode ? "Video link" : snapshot.directVideo.title) : (snapshot.media?.filename ?? snapshot.provider.url ?? "Movie");
  const localMediaId = snapshot.media?.mediaId ?? snapshot.directVideo?.mediaId;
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
        })),
    [snapshot.participants, selfDeviceId],
  );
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
      cameraEnabled: receivesLiveTrack(entry.stream, "video"),
      microphoneEnabled: receivesLiveTrack(entry.stream, "audio"),
      errorCode: entry.errorCode,
      outboundKbps: entry.stats ? entry.stats.outboundKbps : null,
    };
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
  const isDraftTooLong = encodedDraftLength > CHAT_BODY_MAX_BYTES;
  const markChatRead = chat.markRead;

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

  const controlsHeld = isComposing || isHistoryOpen || isPrivacyMode;
  const showControls = useCallback(() => {
    controlsDeadline.current = performance.now() + 3_200;
    setControlsVisible(true);
    if (controlsHeld || controlsTimer.current !== null) return;
    const check = () => {
      controlsTimer.current = null;
      const remaining = controlsDeadline.current - performance.now();
      if (remaining > 0) {
        controlsTimer.current = window.setTimeout(check, Math.ceil(remaining));
      } else if (!document.activeElement?.closest(".cinema-dock")) {
        setControlsVisible(false);
      }
    };
    controlsTimer.current = window.setTimeout(check, 3_200);
  }, [controlsHeld]);

  useEffect(() => {
    if (controlsHeld || controlsVisible) showControls();
    return () => {
      if (controlsTimer.current != null) {
        window.clearTimeout(controlsTimer.current);
        controlsTimer.current = null;
      }
    };
  }, [controlsHeld, controlsVisible, showControls]);

  useEffect(() => {
    if (isHistoryVisible && !isGhostMode && !isPrivacyMode && chat.unread) markChatRead();
  }, [chat.unread, isHistoryVisible, isGhostMode, isPrivacyMode, markChatRead]);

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
    showControls();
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

  /**
   * Surfaces a failed control action through the existing cinematic notice
   * surface, so a button that could not do its job says so instead of looking
   * like it did nothing. Auto-clears like the other transient notices, and only
   * if the same message is still showing (a newer notice is left alone).
   */
  const showControlNotice = setPrivacyNotice;

  useEffect(() => {
    if (!privacyNotice) return;
    const timer = window.setTimeout(() => { setPrivacyNotice(""); }, privacyNoticeMs);
    return () => { window.clearTimeout(timer); };
  }, [privacyNotice]);

  const playbackDisabled = !(isHost || sharedControls) ||
    snapshot.directVideo?.ready === false || !playbackControlsEnabled(snapshot.sync.roomState);
  const seek = useCallback((deltaMs: number) => {
    if (playbackDisabled) return;
    void seekRelative(deltaMs).then(onSnapshot).catch(() => {
      showControlNotice("Movie Party could not seek.");
    });
  }, [onSnapshot, playbackDisabled, showControlNotice]);
  const togglePlayback = useCallback(() => {
    if (playbackDisabled) return;
    const action = playbackToggleAction(snapshot.sync.roomState);
    if (action === "NONE") return;
    const command = action === "PAUSE" ? pausePlayback : resumePlayback;
    void command().then(onSnapshot).catch(() => {
      showControlNotice("Movie Party could not change playback.");
    });
  }, [onSnapshot, playbackDisabled, showControlNotice, snapshot.sync.roomState]);

  useEffect(() => {
    const handleKeyDown = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.altKey || event.ctrlKey || event.metaKey) return;
      const interactive = event.target instanceof Element &&
        event.target.closest("input, textarea, select, button, summary, a, [contenteditable=true], [role=slider], [role=dialog]");
      if (event.key === "Escape") setChatVisibility(closedChatOverlay);
      if (interactive || event.repeat) return;
      showControls();
      const action = cinemaShortcut(event.key, !playbackDisabled, canToggleChat(isSocialHiddenMode));
      if (!action) return;
      event.preventDefault();
      switch (action) {
        case "back": seek(-10_000); break;
        case "forward": seek(10_000); break;
        case "playback": togglePlayback(); break;
        case "mic": call.toggle("audio"); break;
        case "camera": call.toggle("video"); break;
        case "compose": setChatVisibility(openChatManually()); break;
        case "chat": setChatVisibility(toggleChatVisibility); break;
      }
    };
    window.addEventListener("keydown", handleKeyDown);
    return () => { window.removeEventListener("keydown", handleKeyDown); };
  }, [call, isSocialHiddenMode, playbackDisabled, seek, showControls, toggleChatVisibility, togglePlayback]);

  const sendMessage = (event: SyntheticEvent<HTMLFormElement>) => {
    event.preventDefault();
    if (chat.submit(draft)) setDraft("");
  };

  const sendReaction = (reaction: string) => {
    const roomId=snapshot.room.roomId;
    if (isSocialHiddenMode || !roomId) return;
    setReactionWarning("");
    void sendBackendReaction(reaction,roomId,snapshot.sessionGeneration).then(
      (next) => {
        onSnapshot(next);
      },
      (error: unknown) => {
        const detail = error instanceof Error ? error.message : typeof error === "string" ? error : "";
        setReactionWarning(/rate|limit|too many/i.test(detail) ? "Reaction limit reached" : "Reaction not confirmed. Check your connection and try again.");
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

  const nativePictureReady=snapshot.playback.adapter==="nativeLibmpv" && ["PLAYING","PAUSED","READY"].includes(snapshot.player.state);
  useEffect(()=>{
    if (!nativePictureReady) return;
    const preferences=loadPersonalization();
    let cancelled=false, timer=0, attempts=0;
    const apply=()=>void Promise.all([setPlaybackSubtitleStyle(preferences.subtitleStyle),
      setPlaybackDeviceOptions(preferences.deviceOptions??DEFAULT_DEVICE_OPTIONS)]).catch(()=>{
      if(!cancelled && ++attempts<3) timer=window.setTimeout(apply,750);
    });
    apply();
    return()=>{cancelled=true;window.clearTimeout(timer);};
  },[nativePictureReady,localMediaId,snapshot.sessionGeneration]);
  useEffect(()=>{setLocalTracks(null);},[localMediaId,snapshot.sessionGeneration]);

  const youtube = snapshot.providerContent?.selection?.provider === "youtube";
  const controls = (
    <CinemaControls
      visible={youtube || controlsVisible}
      isPlaying={snapshot.sync.roomState === "PLAYING"}
      playbackDisabled={playbackDisabled}
      currentMs={snapshot.player.positionMs}
      durationMs={snapshot.player.durationMs}
      onSeekRelative={seek}
      onTogglePlayback={togglePlayback}
      microphoneEnabled={localMicrophoneEnabled}
      microphonePending={call.pendingMic} cameraPending={call.pendingCamera}
      onToggleMicrophone={() => { call.toggle("audio"); }}
      cameraEnabled={localCameraEnabled}
      onToggleCamera={() => { call.toggle("video"); }}
      chatOpen={isComposing || isHistoryOpen}
      hasUnreadChat={chat.unread}
      onToggleChat={() => {
        // If the composer is up but the history panel has
        // auto-hidden, re-summon the panel instead of closing chat.
        if (isComposing) {
          setChatVisibility(toggleChatVisibility);
          return;
        }
        markChatRead();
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
        if(!snapshot.room.roomId)return;
        void setSharedControls(!sharedControls,snapshot.room.roomId,snapshot.sessionGeneration)
          .then(onSnapshot)
          .catch((error: unknown) => {
            console.error("set_shared_controls failed", error);
            showControlNotice("Movie Party could not change who can control playback.");
          });
      }}
      onLeave={onLeave}
      tracks={!youtube ? <TrackMenu key={localMediaId} visible={controlsVisible} onTracksChange={setLocalTracks} /> : null}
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
      <header className="cinema-topbar" aria-label="Cinema controls and status">
        <div className="cinema-room-status" aria-live="polite">
          {syncIndicator === "IN_SYNC" ? <StatusIndicator state="sync" label="In sync" /> :
            syncIndicator === "SYNCING" ? <StatusIndicator state="waiting" label={snapshot.player.state === "BUFFERING" ? "Buffering" : "Syncing"} /> : null}
        </div>
        <div className="cinema-topbar-actions">
          <GroupRosterOverlay
          participants={snapshot.participants}
          isHost={isHost}
          buffering={snapshot.buffer.bufferingParticipants ?? []}
          bufferingIds={snapshot.buffer.bufferingParticipantIds}
          capacity={snapshot.room.partyCapacity}
          onRemove={isHost ? handleRemoveMember : undefined}
          removingDeviceId={removingDeviceId}
          error={groupRosterError}
          call={!isSocialHiddenMode?call:undefined}
        />
          {roomModes}
        </div>
      </header>
        {!isSocialHiddenMode && <CallTile
          peerName={focusedCallMember?.displayName ?? peerName}
          remoteConnected={
            focusedCallPeer ? focusedCallPeer.state === "connected" : (peer?.connected ?? false)
          }
          remoteStream={focusedCallPeer ? focusedCallPeer.stream : null}
          localStream={callLocalStream}
          session={callTileSession}
          onSessionChange={onCallTileSessionChange}
          callMode={callMode}
        />}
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
        onBlur={() => {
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
                snapshot.directVideo && !isPrivacyMode
                  ? <DirectVideoLink sessionGeneration={snapshot.sessionGeneration} room={snapshot.directVideo} onSnapshot={onSnapshot} />
                  : <p>The local player reported an error. Playback is paused for the room.</p>
              ) : playerIsPreparing ? (
                <p>Setting up the local player and synchronizing the room.</p>
              ) : null}
            </div>
          )}
          {snapshot.player.errorMessage && <p className="player-error" role="status">{snapshot.player.errorMessage}</p>}
        </div>
        {!isSocialHiddenMode && callPeers.length > 1 ? (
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
            capacityNote={call.capacityNote}
          />
        ) : null}
        {!isSocialHiddenMode && <ChatBubbles
          queue={chat.queue}
          movieHeightPx={movieHeightPx}
          // M16: a subtitle is on screen when libmpv has one selected. The
          // bubble zone steps aside for the real selection instead of a
          // hardcoded `false`.
          subtitlesActive={(snapshot.playerTracks ?? localTracks)?.selectedSubtitle != null}
          subtitleFontScale={subtitleFontScale}
          subtitlePosition={subtitlePosition}
          onPrune={chat.prune}
        />}
        {isComposing && !isSocialHiddenMode ? (
          <ChatCompose
            draft={draft}
            delivery={chat.delivery}
            onRetry={chat.retry}
            isDraftTooLong={isDraftTooLong}
            onDraftChange={setDraft}
            onSubmit={sendMessage}
            onClose={() => {
              setChatVisibility((current) => ({ ...current, manualOpen: false }));
            }}
          />
        ) : null}
        {isHistoryVisible && !isSocialHiddenMode ? (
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
        {showBufferingOverlay && !(snapshot.directVideo && playerHasFailed) ? (
          <BufferingOverlay
            bufferingParticipant={snapshot.buffer.bufferingParticipant}
            peerName={peerName}
            percent={snapshot.directVideo ? undefined : snapshot.buffer.percent}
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
        {(privacyNotice || call.notice) ? (
          <div className="privacy-toast" role="status" aria-live="polite">
            {privacyNotice || call.notice}
          </div>
        ) : null}
        {reactionTrayOpen ? (
          <ReactionTray warning={reactionWarning} onSendReaction={sendReaction} />
        ) : null}
        {!youtube && controls}
      </section>
      {youtube && <footer className="youtube-controls">{controls}</footer>}
    </main>
  );
}

import { Maximize2, MicOff, Minus, Video } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import {
  canInitiateDragFrom,
  parkCallTile,
  clampCameraCardSize,
  clampCameraCardHeight,
  saveCallTilePosition,
  deriveRemoteCallPresentation,
  receivesLiveTrack,
  minimizeCallTile,
  restoreCallTile,
  withModeDefaultHeight,
  type CallTileSessionState,
} from "./callTileState";

type CallTileProps = {
  peerName: string;
  remoteConnected: boolean;
  /** Live remote media from the cross-device session. */
  remoteStream: MediaStream | null;
  /** Live self-view media (muted; never plays locally). */
  localStream: MediaStream | null;
  session: CallTileSessionState;
  onSessionChange: (next: CallTileSessionState) => void;
  /**
   * Current call mode. Voice-only has no video stage, so the card collapses to
   * a bar instead of reserving a 16:9 hole over the film.
   */
  callMode?: "VIDEO_VOICE" | "VOICE_ONLY" | "OFF";
  /**
   * Bottom strip the tile must never cover (the cinema control dock with
   * the final action button). 0 = nothing reserved.
   */
  reservedBottomPx?: number;
  /** Keep the app’s always-visible mode controls clear. */
  reservedTopPx?: number;
  /** Lobby placement is in flow and cannot cover readiness actions. */
  placement?: "floating" | "inline";
};

const COMPACT_RESIZE_STEP = 12;

export function CallTile({
  peerName,
  remoteConnected,
  remoteStream,
  localStream,
  session,
  onSessionChange,
  callMode = "VIDEO_VOICE",
  reservedBottomPx = 0,
  reservedTopPx = 0,
  placement = "floating",
}: CallTileProps) {
  const tileRef = useRef<HTMLElement>(null);
  const transferFocus = useRef(false);
  useLayoutEffect(() => {
    if (!transferFocus.current) return;
    transferFocus.current = false;
    tileRef.current?.querySelector<HTMLButtonElement>(session.isMinimized ? ".camera-restore-control" : "[data-video-toggle]")?.focus();
  }, [session.isMinimized]);
  // Voice ↔ video switches resize a card that is still at a default height,
  // and leave a height the user chose alone.
  const previousMode = useRef(callMode);
  useEffect(() => {
    const previous = previousMode.current;
    if (previous === callMode) {
      return;
    }
    previousMode.current = callMode;
    const next = withModeDefaultHeight(session, previous, callMode);
    if (next !== session) {
      onSessionChange(next);
    }
  }, [callMode, session, onSessionChange]);
  const remoteVideoRef = useRef<HTMLVideoElement | null>(null);
  const selfViewRef = useRef<HTMLVideoElement | null>(null);
  const dragOffset = useRef({ x: 0, y: 0 });
  const activePointerId = useRef<number | null>(null);
  const [isDragging, setIsDragging] = useState(false);
  // §4 call-tile diet: the header toggle that shows/hides the peer's
  // video. Suppressed shows the avatar instead — the feed is still
  // attached (audio keeps playing), just not displayed.
  const [videoSuppressed, setVideoSuppressed] = useState(false);
  // A seated person is not necessarily sending media. Use the existing
  // call connection's tracks, not optimistic flags from the room roster.
  const remote = deriveRemoteCallPresentation(
    receivesLiveTrack(remoteStream, "video"),
    receivesLiveTrack(remoteStream, "audio"),
    remoteConnected,
  );
  const showLiveRemoteVideo = remote.showVideo && !videoSuppressed;
  // A recovered video element may mount onto the same stream object.
  useEffect(() => {
    const element = remoteVideoRef.current;
    if (!element) {
      return;
    }
    if (element.srcObject !== remoteStream) {
      element.srcObject = remoteStream;
    }
    if (remoteStream) {
      void element.play().catch(() => undefined);
    }
  }, [remoteStream, showLiveRemoteVideo]);

  const hasLocalVideo = (localStream?.getVideoTracks().length ?? 0) > 0;
  useEffect(() => {
    const element = selfViewRef.current;
    if (!element) {
      return;
    }
    if (element.srcObject !== localStream) {
      element.srcObject = localStream;
    }
    if (localStream) {
      void element.play().catch(() => undefined);
    }
  }, [localStream, hasLocalVideo]);

  const clampPosition = useCallback(
    (x: number, y: number, size?: { width: number; height: number }) => {
      const element = tileRef.current;
      const rect = element?.getBoundingClientRect();
      const shell = element?.closest(".cinema-shell");
      const obstacles = Array.from(shell?.querySelectorAll(
        ".cinema-room-status:not(:empty), .cinema-topbar-actions, .cinema-dock, .youtube-player-slot",
      ) ?? [], el => el.getBoundingClientRect());
      return parkCallTile(
        { x, y },
        { width: window.innerWidth, height: window.innerHeight },
        size ?? { width: rect?.width ?? 184, height: rect?.height ?? 150 },
        obstacles, reservedBottomPx, reservedTopPx,
      );
    },
    [reservedBottomPx, reservedTopPx],
  );

  const updateSession = useCallback(
    (next: Partial<CallTileSessionState>) => {
      onSessionChange({ ...session, ...next });
    },
    [onSessionChange, session],
  );

  useEffect(() => {
    if (placement === "inline") return;
    const handleResize = () => {
      const position = clampPosition(session.position.x, session.position.y);
      if (position.x !== session.position.x || position.y !== session.position.y) {
        updateSession({ position });
      }
    };

    handleResize();
    const shell = tileRef.current?.closest(".cinema-shell");
    const observer = typeof ResizeObserver !== "undefined" ? new ResizeObserver(handleResize) : null;
    if (shell) for (const el of shell.querySelectorAll(".cinema-topbar, .cinema-topbar-actions, .cinema-dock, .youtube-player-slot"))
      observer?.observe(el);
    window.addEventListener("resize", handleResize);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", handleResize);
    };
  }, [clampPosition, placement, session, updateSession]);

  useEffect(() => {
    document.body.classList.toggle("call-tile-dragging", isDragging);
    return () => {
      document.body.classList.remove("call-tile-dragging");
    };
  }, [isDragging]);

  const stopDrag = (event: ReactPointerEvent<HTMLElement>) => {
    if (activePointerId.current !== event.pointerId) {
      return;
    }
    if (event.currentTarget.hasPointerCapture(event.pointerId)) {
      event.currentTarget.releasePointerCapture(event.pointerId);
    }
    activePointerId.current = null;
    setIsDragging(false);
    // §28: persist location locally when a drag ends.
    saveCallTilePosition(session.position);
  };

  const startDrag = (event: ReactPointerEvent<HTMLElement>) => {
    if (!canInitiateDragFrom(event.target as Element | null)) {
      return;
    }

    const rect = event.currentTarget.getBoundingClientRect();
    dragOffset.current = { x: event.clientX - rect.left, y: event.clientY - rect.top };
    activePointerId.current = event.pointerId;
    event.preventDefault();
    event.currentTarget.setPointerCapture(event.pointerId);
    setIsDragging(true);
  };

  const moveDrag = (event: ReactPointerEvent<HTMLElement>) => {
    if (activePointerId.current !== event.pointerId) {
      return;
    }
    event.preventDefault();
    updateSession({
      position: clampPosition(event.clientX - dragOffset.current.x, event.clientY - dragOffset.current.y),
    });
  };

  if (session.isHidden) {
    return null;
  }

  const initials =
    peerName
      .split(" ")
      .map((part) => part[0])
      .join("")
      .slice(0, 2)
      .toUpperCase() || "MP";

  return (
    <article
      ref={tileRef}
      className={`camera-card ${placement === "inline" ? "camera-card--inline" : ""} ${session.isMinimized ? "is-minimized" : ""} ${isDragging ? "is-dragging" : ""}`}
      aria-label={`${peerName} call`}
      style={
        placement === "inline" ? undefined : session.isMinimized
          ? { left: session.position.x, top: session.position.y }
          : {
              left: session.position.x,
              top: session.position.y,
              width: `${String(session.sizePx)}px`,
              height: `${String(session.heightPx)}px`,
            }
      }
      title={session.isMinimized ? `${peerName} — click to restore` : undefined}
      onClick={
        session.isMinimized
          ? () => {
              onSessionChange(restoreCallTile(session));
            }
          : undefined
      }
      onPointerDown={placement === "inline" ? undefined : startDrag}
      onPointerMove={moveDrag}
      onPointerUp={stopDrag}
      onPointerCancel={stopDrag}
    >
      {session.isMinimized || placement === "inline" ? null : (
        <button
          type="button"
          className="camera-card-resize"
          data-call-tile-control
          aria-label="Resize camera card"
          title="Drag or use arrow keys to resize"
          onKeyDown={(event) => {
            const horizontal = event.key === "ArrowLeft" ? -1 : event.key === "ArrowRight" ? 1 : 0;
            const vertical = event.key === "ArrowUp" ? -1 : event.key === "ArrowDown" ? 1 : 0;
            if (!horizontal && !vertical) return;
            event.preventDefault();
            event.stopPropagation();
            const sizePx = clampCameraCardSize(session.sizePx + horizontal * COMPACT_RESIZE_STEP);
            const heightPx = clampCameraCardHeight(session.heightPx + vertical * COMPACT_RESIZE_STEP);
            updateSession({
              sizePx,
              heightPx,
              position: clampPosition(session.position.x, session.position.y, { width: sizePx, height: heightPx }),
            });
          }}
          onPointerDown={(event) => {
            event.preventDefault();
            event.stopPropagation();
            const startX = event.clientX;
            const startY = event.clientY;
            const startSize = session.sizePx;
            const startHeight = session.heightPx;
            // Both axes resize together from the bottom-right grip: dx
            // drives width, dy drives height. Each is clamped in its own
            // spec range so the header always stays visible.
            const onMove = (moveEvent: PointerEvent) => {
              const sizePx = clampCameraCardSize(startSize + (moveEvent.clientX - startX));
              const heightPx = clampCameraCardHeight(
                startHeight + (moveEvent.clientY - startY),
              );
              // F12: growing the card must not push it over the reserved dock
              // strip. `clampPosition` reads the live DOM rect, which still
              // reports the PRE-resize size at this point, so clamp against the
              // incoming dimensions instead.
              updateSession({
                sizePx,
                heightPx,
                position: clampPosition(session.position.x, session.position.y, { width: sizePx, height: heightPx }),
              });
            };
            const onUp = () => {
              window.removeEventListener("pointermove", onMove);
              window.removeEventListener("pointerup", onUp);
            };
            window.addEventListener("pointermove", onMove);
            window.addEventListener("pointerup", onUp);
          }}
        />
      )}
      {session.isMinimized ? null : (
        <header className="camera-card-header">
          <strong>{peerName}</strong>
          <div className="camera-card-actions">
            <button
              type="button"
              onClick={() => {
                setVideoSuppressed((current) => !current);
              }}
              aria-label={videoSuppressed ? "Show video" : "Hide video"}
              title={videoSuppressed ? "Show video" : "Hide video"}
              data-call-tile-control
              data-video-toggle
              data-active={videoSuppressed ? "off" : "on"}
            >
              <Video className="w-3.5 h-3.5" strokeWidth={1.7} />
            </button>
            <button
              type="button"
              onClick={() => {
                transferFocus.current = true;
                onSessionChange(minimizeCallTile(session));
              }}
              aria-label="Minimize call tile"
              title="Minimize call tile"
              data-call-tile-control
            >
              <Minus className="w-3.5 h-3.5" strokeWidth={1.7} />
            </button>
          </div>
        </header>
      )}

      <div className="camera-video-stage">
        {showLiveRemoteVideo ? (
          <video
            ref={remoteVideoRef}
            className="camera-remote-video"
            muted
            autoPlay
            playsInline
            aria-label={`${peerName} video`}
          />
        ) : (
          <div className="camera-avatar" aria-label={videoSuppressed ? `${peerName} video hidden` : `${peerName} camera off`}>
            {initials}
          </div>
        )}
        {remote.showMutedIndicator ? (
          <span className="remote-muted-indicator" aria-label={`${peerName} microphone muted`}>
            <MicOff className="w-3.5 h-3.5" strokeWidth={1.8} />
          </span>
        ) : null}
        {hasLocalVideo ? (
          <video
            ref={selfViewRef}
            className="camera-self-view"
            autoPlay
            playsInline
            muted
            aria-label="Your camera preview"
          />
        ) : null}
        {session.isMinimized ? (
          <button
            type="button"
            className="camera-restore-control"
            onClick={(event) => {
              event.stopPropagation();
              transferFocus.current = true;
              onSessionChange(restoreCallTile(session));
            }}
            aria-label="Restore call tile"
            title="Restore call tile"
            data-call-tile-control
          >
            <Maximize2 className="w-3.5 h-3.5" strokeWidth={1.7} />
          </button>
        ) : null}
      </div>
    </article>
  );
}

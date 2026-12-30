import { CallVideoSurface } from "../call/CallVideoSurface";
import { Maximize2, MicOff, Minus, Video } from "lucide-react";
import { useCallback, useEffect, useLayoutEffect, useRef, useState, type PointerEvent as ReactPointerEvent } from "react";
import {
  canInitiateDragFrom,
  parkCallTile,
  clampCameraCardSize,
  clampCameraCardHeight,
  callTileDockHeightLimit,
  renderedCallTileHeight,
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
  const dragOffset = useRef({ x: 0, y: 0 });
  const activePointerId = useRef<number | null>(null);
  const dragOrigin = useRef({ x: 0, y: 0 });
  const draggedBeyondTap = useRef(false);
  const [dockHeightLimit, setDockHeightLimit] = useState<number | null>(null);
  const visibleHeight = renderedCallTileHeight(session.heightPx, dockHeightLimit);
  const [isDragging, setIsDragging] = useState(false);
  const resizeCleanup=useRef<(()=>void)|null>(null);
  useEffect(()=>()=>resizeCleanup.current?.(),[]);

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
  const hasLocalVideo = (localStream?.getVideoTracks().length ?? 0) > 0;

  const readDockHeightLimit = useCallback(() => {
    const dock = tileRef.current?.closest(".cinema-shell")?.querySelector(".cinema-dock")?.getBoundingClientRect();
    return callTileDockHeightLimit({ width: window.innerWidth, height: window.innerHeight }, dock, reservedTopPx, reservedBottomPx);
  }, [reservedTopPx, reservedBottomPx]);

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

  const resizeFrom = (width: number, height: number, dx: number, dy: number) => {
    const sizePx = clampCameraCardSize(width + dx);
    const heightPx = clampCameraCardHeight(height + dy);
    const limit = readDockHeightLimit();
    setDockHeightLimit(limit);
    updateSession({
      sizePx,
      heightPx,
      position: clampPosition(session.position.x, session.position.y, {
        width: sizePx,
        height: renderedCallTileHeight(heightPx, limit),
      }),
    });
  };

  useLayoutEffect(() => {
    if (placement === "inline" || session.isHidden) return;
    const handleResize = () => {
      const limit = readDockHeightLimit();
      setDockHeightLimit(limit);
      // Do not rewrite the requested session size on temporary window
      // reflow; a larger safe viewport restores that size automatically.
      const fitted = session.isMinimized || limit === null ? undefined : {
        width: session.sizePx,
        height: renderedCallTileHeight(session.heightPx, limit),
      };
      const position = clampPosition(session.position.x, session.position.y, fitted);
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
  }, [clampPosition, placement, readDockHeightLimit, session, updateSession]);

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
    dragOrigin.current = { x: event.clientX, y: event.clientY };
    draggedBeyondTap.current = false;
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
    if (Math.hypot(event.clientX - dragOrigin.current.x, event.clientY - dragOrigin.current.y) > 4) {
      draggedBeyondTap.current = true;
    }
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
              height: `${String(visibleHeight)}px`,
            }
      }
      title={session.isMinimized ? `${peerName} — click to restore` : undefined}
      onClick={
        session.isMinimized
          ? () => {
              // Pointer capture may dispatch a click after a real drag.
              // Consume that click, but a deliberate tap still restores.
              if (draggedBeyondTap.current) {
                draggedBeyondTap.current = false;
                return;
              }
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
            resizeFrom(session.sizePx, visibleHeight, horizontal * COMPACT_RESIZE_STEP, vertical * COMPACT_RESIZE_STEP);
          }}
          onPointerDown={(event) => {
            event.preventDefault();
            event.stopPropagation();
            const startX = event.clientX;
            const startY = event.clientY;
            const startSize = session.sizePx;
            const startHeight = visibleHeight;
            resizeCleanup.current?.();
            const pointer=event.pointerId;
            const onMove=(move:PointerEvent)=>{
              if(move.pointerId===pointer)resizeFrom(startSize,startHeight,move.clientX-startX,move.clientY-startY);
            };
            const cleanup=()=>{
              window.removeEventListener("pointermove",onMove);
              window.removeEventListener("pointerup",onUp);
              window.removeEventListener("pointercancel",onUp);
              resizeCleanup.current=null;
            };
            const onUp=(up:PointerEvent)=>{if(up.pointerId===pointer)cleanup();};
            resizeCleanup.current=cleanup;
            window.addEventListener("pointermove",onMove);
            window.addEventListener("pointerup",onUp);
            window.addEventListener("pointercancel",onUp);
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
          <CallVideoSurface stream={remoteStream} className="camera-remote-video" label={`${peerName} video`}/>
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
          <CallVideoSurface stream={localStream} className="camera-self-view" label="Your camera preview"/>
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

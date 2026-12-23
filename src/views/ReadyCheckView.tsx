import { sectionEyebrowClass } from "../components/mp/classTokens";
import { idleRoomCall, type RoomCall } from "../call/useRoomCall";
import { YoutubeSlot } from "../youtube/YoutubePanel";
import { m } from "framer-motion";
import { ArrowLeft, ArrowRight, Film } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import type { AppSnapshot } from "../backend/appRuntime";
import { hasCurrentQuorum } from "../sync/readyQuorum";
import { countdownDisplayFrom, countdownHandoff } from "../sync/countdownModel";
import { CinemaButton } from "../components/mp/CinemaButton";
import { ParticipantRoster } from "../components/mp/ParticipantRoster";
import { SilkBackground } from "../components/mp/SilkBackground";
import { StatusIndicator } from "../components/mp/StatusIndicator";
import { useReducedMotion } from "../hooks/useReducedMotion";
import { CallTile } from "../overlays/CallTile";
import type { CallTileSessionState } from "../overlays/callTileState";

type ReadyCheckViewProps = {
  snapshot: AppSnapshot;
  /** §25: host presses Start — schedules the backend-owned countdown. */
  onRequestCountdown: () => void;
  onRetryReady?: () => void;
  /** §25: called when the countdown completes so the shell enters cinema. */
  onStarted: () => void;
  /** Leave Ready Check and return to the lobby (cleanup is backend-owned). */
  onBack: () => void;
  /**
   * MP-06: a failed countdown/back command. Surfaced here rather than vanishing
   * into an unhandled rejection while the button appears to do nothing.
   */
  error?: string | null;
  callTileSession: CallTileSessionState;
  call?: RoomCall;
  roomModes?: React.ReactNode;
  onCallTileSessionChange: (next: CallTileSessionState) => void;
};

export function ReadyCheckView({
  snapshot,
  onRequestCountdown,
  onRetryReady,
  onStarted,
  onBack,
  error,
  callTileSession,
  call = idleRoomCall,
  roomModes,
  onCallTileSessionChange,
}: ReadyCheckViewProps) {
  // §25: the countdown comes from the backend's scheduled operation —
  // never a frontend-invented timer chain. A rAF ticker re-derives the
  // display from the backend-provided deadline each frame.
  const [nowWallMs, setNowWallMs] = useState(() => Date.now());
  const executeAtWallMs = snapshot.sync.pendingOperation?.executeAtWallMs ?? null;
  const display = countdownDisplayFrom(executeAtWallMs, nowWallMs);
  const countdown =
    display.phase === "running" ? display.label : display.phase === "done" ? 0 : null;
  const transitionActive = countdown !== null;
  const prefersReducedMotion = useReducedMotion();

  const everyoneReady =
    hasCurrentQuorum(snapshot.readyVote, snapshot.participants) &&
    (snapshot.media != null || snapshot.provider.url != null || snapshot.directVideo?.ready === true) &&
    snapshot.network.connected &&
    snapshot.room.strictSync;

  // F8: fire the hand-off into the cinema exactly once per countdown. The
  // effect below restarts whenever its deps change — and `onStarted` is
  // re-created by the parent on every render — so a guard local to the effect
  // resets on each run and re-fired on an already-elapsed deadline. Keying the
  // guard on the deadline (held in a ref, so it survives effect re-runs) keeps
  // duplicate ready events, re-renders and reconnects from starting the
  // transition twice, while still allowing a genuinely new countdown.
  const startedForRef = useRef<number | null>(null);

  useEffect(() => {
    if (executeAtWallMs == null) {
      startedForRef.current = null;
      return;
    }
    let frame = 0;
    const tick = () => {
      const next = countdownDisplayFrom(executeAtWallMs, Date.now());
      setNowWallMs(Date.now());
      if (next.phase === "done") {
        const { shouldStart, nextStartedFor } = countdownHandoff(
          executeAtWallMs,
          startedForRef.current,
        );
        startedForRef.current = nextStartedFor;
        if (shouldStart) {
          // The backend commit at the deadline is authoritative; this is
          // the visual handoff into cinema once it has fired.
          onStarted();
        }
        return;
      }
      frame = window.requestAnimationFrame(tick);
    };
    frame = window.requestAnimationFrame(tick);
    return () => {
      window.cancelAnimationFrame(frame);
    };
  }, [executeAtWallMs, onStarted]);

  const enterCinema = () => {
    // §25: Start schedules the backend countdown (host authority, §15).
    onRequestCountdown();
  };

  const peer = snapshot.participants.find((p) => p.role !== snapshot.room.role);
  const peerName = peer?.displayName ?? "Movie partner";
  const roomPeer = call.peers.find((entry) => entry.deviceId === peer?.id);
  const isHost = snapshot.room.role === "HOST";

  return (
    <div
      className={`relative w-screen h-screen overflow-hidden ${snapshot.youtube?.enabled ? "youtube-ready-screen" : ""} ${
        snapshot.ghostMode || snapshot.privacyMode ? "social-hidden" : ""
      }`}
    >
      <SilkBackground variant="dim" />

      <header className="relative z-30 flex flex-wrap items-center justify-between gap-2 px-4 pt-4 sm:px-12 sm:pt-8">
        <button
          type="button"
          onClick={onBack}
          className="flex items-center gap-2 mp-text-secondary hover:mp-text-fg transition text-sm tracking-wider disabled:opacity-30 disabled:hover:mp-text-fg"
          data-testid="ready-back-btn"
        >
          <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Back to lobby
        </button>
        {roomModes ?? <span className={sectionEyebrowClass}>Final check</span>}
      </header>

      <main
        className={` ${snapshot.youtube?.enabled ? "youtube-ready" : ""} relative z-10 max-w-[1300px] mx-auto px-12 h-[calc(100vh-100px)] flex flex-col items-center justify-center text-center`}
      >
        {snapshot.youtube?.enabled && <YoutubeSlot />}
        {error ? (
          <p role="alert" className="mb-4 text-sm mp-text-danger">
            {error}
          </p>
        ) : null}
        <m.span
          initial={{ opacity: 0, y: 8 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.6 }}
          className="text-[11px] tracking-[0.4em] uppercase mp-text-muted"
        >
          ● The room is dimmed
        </m.span>

        <m.h1
          initial={{ opacity: 0, y: 20 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.9, delay: 0.1, ease: [0.22, 1, 0.36, 1] }}
          className="font-serif-display mp-text-fg text-[60px] xl:text-[76px] leading-[0.96] tracking-tight mt-6 max-w-3xl"
        >
          Getting ready
          <br />
          <span className="italic">for cinema</span>
        </m.h1>

        <m.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          transition={{ duration: 0.6, delay: 0.5 }}
          className="mt-10 flex items-center gap-4 mp-text-secondary"
        >
          <Film className="w-4 h-4" strokeWidth={1.5} />
          <span className="font-serif-display text-xl italic max-w-2xl truncate">
            {snapshot.media?.filename ??
              snapshot.providerContent?.selection?.title ??
              snapshot.provider.url ??
              "A Private Cinema"}
          </span>
        </m.div>

        <m.div
          initial={{ opacity: 0, y: 15 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.8, delay: 0.7 }}
          className="mt-12"
        >
          <ParticipantRoster
            participants={snapshot.participants}
            isHost={isHost}
            buffering={snapshot.buffer.bufferingParticipants ?? []}
            bufferingIds={snapshot.buffer.bufferingParticipantIds}
            sharedControls={snapshot.room.sharedControls}
            variant="row"
            testId="ready-roster"
          />
        </m.div>

        <m.div
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          transition={{ duration: 0.8, delay: 1 }}
          className="mt-10"
        >
          <StatusIndicator
            state={everyoneReady ? "ready" : "waiting"}
            label={snapshot.readyVote === "pending" ? "Waiting for host confirmation" : snapshot.readyVote === "rejected" ? "Readiness not confirmed" : !isHost && snapshot.readyVote === "accepted" ? "Your readiness is confirmed" : everyoneReady ? "Everyone is ready" : "Preparing cinema"}
          />
        </m.div>

        <m.div
          initial={{ opacity: 0, y: 10 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.8, delay: 1.1 }}
          className="mt-10"
        >
          {onRetryReady && ["rejected", "invalidated", "waitingForMedia"].includes(snapshot.readyVote ?? "") ? (
            <CinemaButton onClick={onRetryReady}>Try Ready again</CinemaButton>
          ) : countdown === null ? (
            <CinemaButton
              onClick={enterCinema}
              icon={ArrowRight}
              disabled={!isHost || !everyoneReady}
              data-testid="enter-cinema-btn"
            >
              {!isHost ? "Waiting for host" : everyoneReady ? "Enter Cinema" : "Waiting for readiness"}
            </CinemaButton>
          ) : (
            <div
              className="font-serif-display mp-text-fg text-6xl tracking-tight"
              data-testid="cinema-countdown"
            >
              {countdown > 0 ? countdown : "•"}
            </div>
          )}
        </m.div>
      </main>

      {/* The call tile stays reachable above the Ready Check content —
          it must never disappear behind this "Dim the Lights" screen,
          and (reservedBottomPx) never cover the Enter Cinema button. */}
      {!snapshot.ghostMode && !snapshot.privacyMode && <CallTile
        peerName={peerName}
        remoteConnected={roomPeer?.state === "connected"}
        remoteStream={roomPeer?.stream ?? null}
        localStream={call.localStream}
        callMode={snapshot.call.mode}
        session={callTileSession}
        onSessionChange={onCallTileSessionChange}
        reservedBottomPx={150}
      />}

      {transitionActive && !snapshot.youtube?.enabled && (
        <m.div
          className="ready-cinema-transition"
          initial={{ opacity: 0 }}
          animate={{ opacity: 1 }}
          exit={{ opacity: 0 }}
          transition={{ duration: prefersReducedMotion ? 0.01 : 0.24 }}
          aria-live="assertive"
          data-testid="ready-cinema-transition"
        >
          <div className="ready-curtain ready-curtain-left" aria-hidden="true" />
          <div className="ready-curtain ready-curtain-right" aria-hidden="true" />
          <div className="ready-spotlight" aria-hidden="true" />
          <m.div
            key={countdown}
            className="ready-countdown"
            initial={
              prefersReducedMotion
                ? { opacity: 0 }
                : { opacity: 0, scale: 0.86, filter: "blur(10px)" }
            }
            animate={
              prefersReducedMotion ? { opacity: 1 } : { opacity: 1, scale: 1, filter: "blur(0px)" }
            }
            exit={
              prefersReducedMotion
                ? { opacity: 0 }
                : { opacity: 0, scale: 1.08, filter: "blur(12px)" }
            }
            transition={{
              duration: prefersReducedMotion ? 0.01 : 0.34,
              ease: [0.22, 1, 0.36, 1],
            }}
          >
            {countdown > 0 ? countdown : "START"}
          </m.div>
        </m.div>
      )}
    </div>
  );
}

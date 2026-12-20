import { useEffect, useState } from "react";

/**
 * UI_UX_SPEC §40 — DISCONNECT overlay:
 *
 *   "<peer> disconnected.
 *    The movie has been paused.
 *    Reconnecting..."
 *
 * Buttons appear after a short grace:
 *
 *   [ Keep Waiting ]
 *   [ Continue Without <peer> ]   (host only)
 *
 * The grace delay exists so a brief network blip resolves without the user
 * facing a decision. "Continue Without <peer>" is the spec's explicit
 * host-only override of the strict-sync guest gate (§14) — the coordinator
 * marks the guest abandoned and playback resumes solo.
 */

const GRACE_MS = 4_000;

/**
 * The reconnect-dismissal latch after observing `roomState` (F7).
 *
 * "Keep Waiting" dismisses the decision for the CURRENT episode. The latch
 * used to be cleared only by "Continue without guest", so once a user had
 * dismissed one disconnect they never saw the overlay again — every later
 * disconnect passed silently. Scoping the latch to the episode fixes that:
 * the moment the room leaves RECONNECTING the latch clears, so the next
 * disconnect raises its own overlay. While the room stays in RECONNECTING the
 * latch holds, so one episode never stacks duplicate overlays.
 */
export function reconnectLatchAfter(roomState: string, dismissed: boolean): boolean {
  return roomState === "RECONNECTING" ? dismissed : false;
}

type ReconnectOverlayProps = {
  peerName: string;
  isReconnecting: boolean;
  /** Host sees Continue Without Guest; the guest can only keep waiting. */
  isHost: boolean;
  /** §40 Keep Waiting: dismiss the decision, keep waiting for reconnect. */
  onKeepWaiting: () => void;
  /** §40 host-only: continue solo via continue_without_guest. */
  onContinueWithoutGuest: () => void;
};

export function ReconnectOverlay({
  peerName,
  isReconnecting,
  isHost,
  onKeepWaiting,
  onContinueWithoutGuest,
}: ReconnectOverlayProps) {
  const [graceElapsed, setGraceElapsed] = useState(false);

  useEffect(() => {
    if (!isReconnecting) {
      setGraceElapsed(false);
      return undefined;
    }
    const timer = window.setTimeout(() => {
      setGraceElapsed(true);
    }, GRACE_MS);
    return () => {
      window.clearTimeout(timer);
    };
  }, [isReconnecting]);

  if (!isReconnecting) {
    return null;
  }

  return (
    <section
      className="reconnect-overlay"
      role="alertdialog"
      aria-live="assertive"
      aria-label={`${peerName} disconnected`}
      data-testid="reconnect-overlay"
    >
      <h2>{peerName} disconnected.</h2>
      <p>The movie has been paused. Reconnecting...</p>
      {graceElapsed ? (
        <div className="flex items-center gap-3 mt-6">
          <button
            type="button"
            onClick={onKeepWaiting}
            className="px-5 py-2.5 rounded-full border mp-border-border text-sm mp-text-fg hover:mp-bg-hover transition"
            data-testid="reconnect-keep-waiting"
          >
            Keep Waiting
          </button>
          {isHost ? (
            <button
              type="button"
              onClick={onContinueWithoutGuest}
              className="px-5 py-2.5 rounded-full mp-bg-action hover:mp-bg-action-hover text-sm mp-text-on-accent transition"
              data-testid="reconnect-continue-without-guest"
            >
              Continue Without {peerName}
            </button>
          ) : null}
        </div>
      ) : null}
    </section>
  );
}

export default ReconnectOverlay;

import { useEffect, useState } from "react";
import { manualCueAt, MANUAL_CUE_DURATION_MS } from "../../sync/manualCue";
import { CinemaButton } from "./CinemaButton";

/** Local manual aid for an already established website room. It cannot drive
 * the browser, native player, peer clock, or the room coordinator. */
export function ManualCompanionCue() {
  const [deadline, setDeadline] = useState<number | null>(null);
  const [now, setNow] = useState(0);
  useEffect(() => {
    if (deadline === null) return;
    const tick = () => {
      const time = performance.now();
      if (!manualCueAt(deadline, time) || document.hidden) setDeadline(null);
      else setNow(time);
    };
    const timer = window.setInterval(tick, 100);
    const onVisibility = () => { if (document.hidden) setDeadline(null); };
    document.addEventListener("visibilitychange", onVisibility);
    tick();
    return () => { window.clearInterval(timer); document.removeEventListener("visibilitychange", onVisibility); };
  }, [deadline]);
  const cue = manualCueAt(deadline, now);
  const start = () => {
    if (document.hidden) return;
    const time = performance.now();
    setNow(time); setDeadline(time + MANUAL_CUE_DURATION_MS);
  };
  return <section className="manual-companion-cue" aria-label="Manual countdown cue">
    <h2 className="mp-text-fg">Count down together</h2>
    <p className="mp-text-secondary">Local cue only. Count down over your call, then each viewer presses Play in their own browser.</p>
    <div className="manual-cue-actions">
      <div className="manual-cue-clock" role="status" aria-live="polite" aria-atomic="true">
        {cue?.kind === "countdown" ? cue.seconds : cue?.kind === "go" ? "Play now" : "No active cue"}
      </div>
      {cue ? <CinemaButton size="settings" variant="ghost" onClick={() => setDeadline(null)}>Cancel countdown</CinemaButton>
        : <CinemaButton size="settings" variant="neutral" onClick={start}>Start 3-second cue</CinemaButton>}
    </div>
  </section>;
}

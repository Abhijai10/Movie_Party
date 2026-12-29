import { useState } from "react";
import { ArrowRight } from "lucide-react";
import { type AppSnapshot } from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import { openRoomOfficial, openManagedYoutubeFallback, setYoutubeDriver, youtubeScope } from "./YoutubeRuntime";
import { youtubeError } from "./types";

export function YoutubeSlot() {
  return (
    <div className="youtube-player-slot" data-youtube-slot aria-label="YouTube player area">
      <p>Keep this area visible for YouTube. Call and chat stay alongside.</p>
    </div>
  );
}
export function YoutubePanel({
  snapshot,
  onSnapshot,
  lobbyActions,
}: {
  snapshot: AppSnapshot;
  onSnapshot: (next: AppSnapshot) => void;
  lobbyActions?: { onOpenCinema: () => void; onReady: () => void };
}) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const youtube = snapshot.youtube;
  const content = snapshot.providerContent;
  const selection = content?.selection;
  if (
    snapshot.privacyMode ||
    !youtube ||
    (!youtube.previewVideoId && selection?.provider !== "youtube")
  )
    return null;
  const message = youtube.managedFallback ? null : youtubeError(youtube.error, youtube.canOpenOfficialWindow);
  const scope = youtubeScope(snapshot);
  const room = snapshot.room.roomId;
  const preview = Boolean(youtube.previewVideoId);
  const canContinue = !preview && youtube.enabled && !youtube.returningFromManaged && !message && content?.localState === "PLAYBACK_READY";
  const run = (action: () => Promise<unknown>, failure: string) => {
    setError("");
    setBusy(true);
    void action()
      .catch(() => {
        setError(failure);
      })
      .finally(() => {
        setBusy(false);
      });
  };
  return (
    <section className={`youtube-panel${lobbyActions ? " youtube-lobby-panel" : ""}`} aria-label="YouTube playback details">
      <h2>{youtube.metadata?.title ?? selection?.title ?? "YouTube preview"}</h2>
      {youtube.enabled && !youtube.managedFallback && <p className="mp-text-secondary" aria-label="Player origin">Official YouTube player · youtube.com</p>}
      {message && <p role="alert" id="youtube-lobby-gate">{message}</p>}
      {lobbyActions && !youtube.managedFallback && (
        <>
          {!message && <p id="youtube-lobby-gate" role="status">
            {canContinue ? "Video confirmed. Use Ready check to start together." : youtube.returningFromManaged
              ? "Confirming paused return. Play and pause here if needed."
              : "Play the video, then pause it to confirm."}
          </p>}
          <div className="youtube-lobby-actions">
            <CinemaButton size="compact" icon={ArrowRight} disabled={!canContinue}
              aria-describedby="youtube-lobby-gate" data-testid="youtube-open-cinema"
              onClick={lobbyActions.onOpenCinema}>Open Cinema</CinemaButton>
            {canContinue && <CinemaButton size="compact" variant="ghost" data-testid="youtube-ready-check"
              onClick={lobbyActions.onReady}>Ready check</CinemaButton>}
          </div>
        </>
      )}
      {youtube.managedFallback && <p>Video is outside Movie Party. Play, then pause there. Wait for Ready here.</p>}
      {!youtube.enabled && !youtube.previewVideoId && (
        <CinemaButton
          disabled={busy}
          onClick={() => {
            if (!scope) return;
            run(() => setYoutubeDriver(scope).then(onSnapshot), "Could not restart the in-app player.");
          }}
        >
          Use in-app YouTube player
        </CinemaButton>
      )}
      {youtube.canOpenManagedFallback && scope && room && selection && (
        <CinemaButton
          variant="neutral"
          disabled={busy}
          onClick={() => {
            run(
              () => openManagedYoutubeFallback(scope).then(onSnapshot),
              "Managed Chromium couldn’t open this video. Retry in Cinema.",
            );
          }}
        >
          Switch to managed Chromium
        </CinemaButton>
      )}
      <CinemaButton
        variant="ghost"
        size="compact"
        aria-label="Open YouTube separately"
        title={youtube.canOpenOfficialWindow ? "Separate playback is not synced." : "Check title and handoff settings."}
        disabled={busy || !scope || !youtube.canOpenOfficialWindow}
        onClick={() => {
          if (scope) run(() => openRoomOfficial(scope), "Check browser settings and try the current title.");
        }}
      >
        Open YouTube separately
      </CinemaButton>
      {!preview && content?.evidence && <details>
        <summary>Playback details</summary>
        <dl>{content.evidence.map(([label,you,peer])=><div key={label}><dt>{label}</dt><dd>You: {you} · Other viewer: {peer}</dd></div>)}</dl>
      </details>}
      {error && <p role="alert">{error}</p>}
    </section>
  );
}

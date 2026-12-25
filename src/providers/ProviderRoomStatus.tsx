import { providerStackClass, sectionEyebrowClass } from "../components/mp/classTokens";
import { useState } from "react";
import {
  openOfficialProviderSite,
  setProviderManualSync,
  type AppSnapshot,
} from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import { providerContentLabel } from "./roomProviderState";
import { ProviderGestureControl } from "./ProviderGestureControl";

export function ProviderRoomStatus({
  snapshot,
  onSnapshot,
}: {
  snapshot: AppSnapshot;
  onSnapshot: (next: AppSnapshot) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const content = snapshot.providerContent;
  const providerId = content?.selection?.provider;
  if (providerId && providerId !== "youtube") {
    return <section aria-label="External provider" className="space-y-2">
      <p>This service plays outside Cinema. Ask the host to use a manual website room; confirm your own access and edition.</p>
      {!snapshot.privacyMode && <CinemaButton variant="neutral" onClick={() => {
        void openOfficialProviderSite(providerId, content.selection?.canonical_url).catch(() => { setError("Could not open the provider site."); });
      }}>Open official site</CinemaButton>}
      {error && <p role="alert">{error}</p>}
    </section>;
  }
  if (!content?.selection || !snapshot.youtube?.managedFallback) return null;
  const run = (command: () => Promise<AppSnapshot>) => {
    setBusy(true);
    setError(null);
    void command().then(onSnapshot).catch((reason: unknown) => { setError(String(reason)); })
      .finally(() => { setBusy(false); });
  };
  return (
    <section aria-label="Provider content loading" className={providerStackClass}>
      <p className={sectionEyebrowClass}>
        Provider content loading
      </p>
      <p role="status">
        {providerContentLabel(content.localState)} · Partner:{" "}
        {providerContentLabel(content.peerState)}
      </p>
      <p>{snapshot.provider.state.replace(/^[A-Z_]+ · /, "")}</p>
      <p className="provider-companion-title">
        Watching: <strong>{content.selection.title}</strong> ·{" "}
        {content.selection.provider.toUpperCase()}
      </p>
      {content.playbackPhase === "VERIFYING" && (
        <p role="status">Checking both players before confirming playback…</p>
      )}
      {content.playbackPhase === "FAILED" && (
        <p>Playback was not confirmed. Check the video in your browser, then retry Ready.</p>
      )}
      <p>Video plays in the optional managed Chromium window. Only verified player commands are synchronized.</p>
      {snapshot.provider.manualSync ? (
        <div className="provider-manual-sync" role="status">
          <p>
            <strong>Manual sync (limited).</strong>{" "}
            {snapshot.room.role === "HOST"
              ? "Match the positions with your browser controls."
              : "Follow the host using your own browser controls."}
          </p>
          {snapshot.room.role === "HOST" && (
            <CinemaButton
              variant="neutral"
              disabled={busy}
              onClick={() => { run(() => setProviderManualSync(false)); }}
            >
              Resume automatic sync
            </CinemaButton>
          )}
        </div>
      ) : (
        snapshot.room.role === "HOST" && (
          <CinemaButton
            variant="neutral"
            disabled={busy}
            onClick={() => { run(() => setProviderManualSync(true)); }}
          >
            Switch to manual sync
          </CinemaButton>
        )
      )}
      {content.gestureRequired && <ProviderGestureControl />}
      {error && <p role="alert">{error}</p>}
    </section>
  );
}

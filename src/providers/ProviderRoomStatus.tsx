import { useEffect, useState } from "react";
import {
  getProviderCapabilities,
  openProviderBrowser,
  retryRoomProvider,
  setProviderManualSync,
  type AppSnapshot,
  type ProviderCapability,
} from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import { ProviderContentChooser } from "../views/ProviderContentChooser";
import { providerContentLabel, providerContentCanRetry } from "./roomProviderState";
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
  const [capabilities, setCapabilities] = useState<ProviderCapability[]>([]);
  const content = snapshot.providerContent;
  const providerId = content?.selection?.provider ?? null;
  // YouTube owns its own panel and in-app player; this surface is the companion
  // for the managed-browser providers, which had no host controls at all.
  const companionProvider = providerId && providerId !== "youtube" ? providerId : null;
  useEffect(() => {
    if (!companionProvider) return;
    let active = true;
    void getProviderCapabilities()
      .then((value) => {
        if (active) setCapabilities(value);
      })
      .catch(() => undefined);
    return () => {
      active = false;
    };
  }, [companionProvider]);
  if (!content?.selection) return null;
  const needsAttention = content.localState === "ERROR" || content.localState === "AUTH_REQUIRED";
  const run = (command: () => Promise<AppSnapshot>) => {
    setBusy(true);
    setError(null);
    void command().then(onSnapshot).catch((reason: unknown) => { setError(String(reason)); })
      .finally(() => { setBusy(false); });
  };
  return (
    <section aria-label="Provider content loading" className="space-y-3 text-sm mp-text-fg">
      <p className="text-[11px] tracking-[0.28em] uppercase mp-text-muted">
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
      <p>Video plays in your browser, using your own account.</p>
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
        snapshot.room.role === "HOST" &&
        companionProvider && (
          <CinemaButton
            variant="neutral"
            disabled={busy}
            onClick={() => { run(() => setProviderManualSync(true)); }}
          >
            Switch to manual sync
          </CinemaButton>
        )
      )}
      {content.gestureRequired && !snapshot.youtube?.enabled && <ProviderGestureControl />}
      {(content.browserOpenAvailable || providerContentCanRetry(snapshot.room.role, content.localState)) && !snapshot.privacyMode && (
        <CinemaButton
          variant="neutral"
          disabled={busy}
          onClick={() => { run(retryRoomProvider); }}
        >
          {busy ? "Opening…" : "Open in my browser"}
        </CinemaButton>
      )}
      {companionProvider && snapshot.room.role === "HOST" && needsAttention && (
        <CinemaButton
          variant="neutral"
          disabled={busy}
          onClick={() => { run(() => openProviderBrowser(companionProvider)); }}
        >
          Reopen in my browser
        </CinemaButton>
      )}
      {companionProvider && snapshot.room.role === "HOST" && (
        <details className="provider-companion-change">
          <summary>Change title</summary>
          <ProviderContentChooser
            inRoom
            capabilities={capabilities.filter((record) => record.id === companionProvider)}
            providerId={companionProvider}
            onProviderChange={() => undefined}
            onOpenProvider={async (id) => {
              try { onSnapshot(await openProviderBrowser(id)); return true; }
              catch (reason) { setError(String(reason)); return false; }
            }}
            isCreating={busy}
          />
        </details>
      )}
      {error && <p role="alert">{error}</p>}
    </section>
  );
}

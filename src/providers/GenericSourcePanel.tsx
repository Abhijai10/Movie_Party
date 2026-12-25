import { providerStackClass, providerDetailsClass, sectionEyebrowClass } from "../components/mp/classTokens";
import { useState } from "react";
import {
  approveGenericSource,
  confirmGenericSource,
  discoverGenericMedia,
  openGenericSourceLocally,
  publishGenericSource,
  type AppSnapshot,
  type GenericSourceNegotiation,
} from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import { shareableAddress } from "./genericOpening";
import { VideoLinkForm } from "../components/mp/VideoLinkForm";

/**
 * M18A: the guest's own view of the source the host published.
 *
 * The guest answers one question — is the page I have open the same thing? — and
 * Movie Party reports exactly what it compared: a stable page or media
 * identifier when the site offers one, otherwise the title, with the duration
 * listed as evidence and never as proof. A known mismatch offers no
 * confirmation button at all.
 */
export function GenericSourcePanel({
  snapshot,
  onSnapshot,
  isHost,
}: {
  snapshot: AppSnapshot;
  onSnapshot: (next: AppSnapshot) => void;
  isHost: boolean;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  if (snapshot.provider.mode !== "GENERIC_LINK") return null;

  const media = snapshot.provider.genericMedia ?? null;
  const source = media?.source ?? null;
  const negotiation = media?.negotiation ?? null;
  const shareable = shareableAddress(source);

  if (!source) {
    return isHost ? (
      <section aria-label="Shared page" className={providerDetailsClass}>
        <p className={sectionEyebrowClass}>Shared page</p>
        <p>
          Choose a player below to share its site, title and fingerprint.
        </p>
      </section>
    ) : null;
  }

  const run = async (action: () => Promise<AppSnapshot>) => {
    setBusy(true);
    setError(null);
    try {
      onSnapshot(await action());
    } catch (failure) {
      setError(
        failure instanceof Error && failure.message
          ? failure.message
          : "Movie Party could not update this page's source.",
      );
    } finally {
      setBusy(false);
    }
  };

  if (isHost) {
    return (
      <section aria-label="Shared page" className={providerDetailsClass}>
        <p className={sectionEyebrowClass}>Shared page</p>
        <p role="status">
          {source.destination.host} · {evidenceLine(source)} · revision {source.generation}
        </p>
        {source.manualSync && (
          <p className="mp-text-secondary">
            This player supports limited synchronization.
          </p>
        )}
        <CinemaButton
          variant="ghost"
          className="px-6 py-2 text-xs"
          disabled={busy}
          onClick={() => void run(publishGenericSource)}
        >
          {busy ? "Refreshing…" : "Refresh the shared page"}
        </CinemaButton>
        {error && (
          <p role="alert" className="mp-text-warning">
            {error}
          </p>
        )}
      </section>
    );
  }

  return (
    <section aria-label="Shared source" className={providerStackClass}>
      <p className={sectionEyebrowClass}>Shared source</p>
      <p className="mp-text-secondary">
        The other participant is watching <span className="mp-text-fg">{source.destination.host}</span>
        {source.title ? ` · ${source.title}` : ""}
      </p>

      <Verdict negotiation={negotiation} source={source} />

      {negotiation?.needsReinspection && negotiation.phase !== "offered" && (
        <p className="mp-text-secondary">The page changed. Checking it again.</p>
      )}

      {negotiation?.phase === "offered" && (
        <>
          {shareable ? (
            <>
              <p className="mp-text-secondary">
                Open explicitly in your browser. The address has no sign-in or query.
              </p>
              <p className="break-all text-xs mp-text-muted">{shareable}</p>
              <CinemaButton
                variant="primary"
                className="px-6 py-2 text-xs"
                disabled={busy}
                onClick={() =>
                  void run(() => approveGenericSource(negotiation.generation, "shared"))
                }
              >
                {busy ? "Opening the page…" : "Open the page the host shared"}
              </CinemaButton>
            </>
          ) : (
            <p className="mp-text-secondary">
              Open the same movie using your own address.
            </p>
          )}
          <VideoLinkForm intent="manualRoom" action="openExternal" busy={busy} label="Address on this device" button={busy ? "Opening…" : "Open this address"}
            onLink={(url) => void run(() => openGenericSourceLocally(url))} />
          <CinemaButton
            variant="ghost"
            className="px-6 py-2 text-xs"
            disabled={busy}
            onClick={() =>
              void run(() => approveGenericSource(negotiation.generation, "local"))
            }
          >
            {busy ? "Checking the page…" : "Use the page I have open"}
          </CinemaButton>
          <p className="text-xs mp-text-muted">
            Your address stays on this device. It is not stored or shared.
          </p>
        </>
      )}

      {negotiation?.phase === "needsConfirmation" && (
        <CinemaButton
          variant="primary"
          className="px-6 py-2 text-xs"
          disabled={busy}
          onClick={() => void run(() => confirmGenericSource(negotiation.generation))}
        >
          {busy ? "Confirming…" : "This is the same movie"}
        </CinemaButton>
      )}

      {(negotiation?.phase === "opened" ||
        negotiation?.phase === "unavailable" ||
        negotiation?.phase === "limited") && (
        <CinemaButton
          variant="ghost"
          className="px-6 py-2 text-xs"
          disabled={busy}
          onClick={() => void run(discoverGenericMedia)}
        >
          {busy ? "Checking…" : "Check this page's player"}
        </CinemaButton>
      )}

      {negotiation?.missingOperations && negotiation.missingOperations.length > 0 && (
        <p className="mp-text-secondary">
          Not available on this page: {negotiation.missingOperations.join(", ")}. Play and pause stay
          manual for those.
        </p>
      )}

      {error && (
        <p role="alert" className="mp-text-warning">
          {error}
        </p>
      )}
    </section>
  );
}

function Verdict({
  negotiation,
  source,
}: {
  negotiation: GenericSourceNegotiation | null;
  source: NonNullable<AppSnapshot["provider"]["genericMedia"]>["source"];
}) {
  if (!negotiation) {
    return <p role="status">Waiting for the host’s player.</p>;
  }
  const delta = typeof negotiation.timeline === "object" && negotiation.timeline
    ? Math.round(Math.abs(negotiation.timeline.differs.hostMs - negotiation.timeline.differs.guestMs) / 1000)
    : null;
  const full = negotiation.compatibility === "verified" && negotiation.automatic === "full";
  const mismatch = negotiation.compatibility === "mismatch";
  const copy = {
    verified: full ? "Same source: play, pause and seek stay together."
      : "Same source, limited sync" + (delta == null ? "." : ` · ${String(delta)}s difference.`),
    metadataMatchNeedsConfirmation: source?.durationMs
      ? `Likely the same film (${String(Math.round(source.durationMs / 60000))} min), but duration is not proof. Confirm only if it matches.`
      : "Likely the same film, but no stable identifier. Confirm only if it matches.",
    mismatch: "The pages are showing different media.",
    liveUnseekable: "Live or unseekable. Synchronization stays manual.",
    missingPlayer: "No player found. Start the video on your page and check again.",
    unsupportedControl: "The player does not support automatic controls.",
  };
  return <p role={mismatch ? "alert" : "status"} className={mismatch ? "mp-text-warning" : full ? "mp-text-success" : undefined}>
    {negotiation.compatibility ? copy[negotiation.compatibility] : negotiation.message ?? "Comparing the pages."}
  </p>;
}

function evidenceLine(source: NonNullable<AppSnapshot["provider"]["genericMedia"]>["source"]): string {
  if (!source) return "no detail";
  const parts = [`fingerprint ${source.fingerprint ?? "unavailable"}`];
  if (source.durationMs) parts.push(`${String(Math.round(source.durationMs / 60000))} min`);
  if (source.live) parts.push("live");
  return parts.join(", ");
}

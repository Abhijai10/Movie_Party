import { useState } from "react";
import {
  approveGenericSource,
  confirmGenericSource,
  discoverGenericMedia,
  publishGenericSource,
  type AppSnapshot,
  type GenericSourceNegotiation,
} from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";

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

  if (!source) {
    return isHost ? (
      <section aria-label="Shared page" className="space-y-2 text-sm text-white/70">
        <p className="text-[11px] tracking-[0.28em] uppercase text-white/50">Shared page</p>
        <p>
          Nothing is shared yet. Choose this page&apos;s player below and Movie Party will describe
          it for the other participant — the origin, the title and a fingerprint of what is playing.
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
      <section aria-label="Shared page" className="space-y-2 text-sm text-white/70">
        <p className="text-[11px] tracking-[0.28em] uppercase text-white/50">Shared page</p>
        <p role="status">
          {source.destination.host} is described for this room — {evidenceLine(source)}. Editing
          generation {source.generation}.
        </p>
        {source.manualSync && (
          <p className="text-white/60">
            This player cannot be fully driven, so the room runs in limited synchronization.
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
          <p role="alert" className="text-amber-200/90">
            {error}
          </p>
        )}
      </section>
    );
  }

  return (
    <section aria-label="Shared source" className="space-y-3 text-sm text-white/80">
      <p className="text-[11px] tracking-[0.28em] uppercase text-white/50">Shared source</p>
      <p className="text-white/60">
        The other participant is watching <span className="text-white/90">{source.destination.host}</span>
        {source.title ? ` · ${source.title}` : ""}
      </p>

      <Verdict negotiation={negotiation} source={source} />

      {negotiation?.needsReinspection && negotiation.phase !== "offered" && (
        <p className="text-white/60">The page changed. Checking it again before anything is driven.</p>
      )}

      {negotiation?.phase === "offered" && (
        <>
          <p className="text-white/60">
            Open the same movie in your own browser first. Movie Party will only look at the page you
            already have open — it never receives your sign-in or a link containing one.
          </p>
          <CinemaButton
            variant="primary"
            className="px-6 py-2 text-xs"
            disabled={busy}
            onClick={() => void run(() => approveGenericSource(negotiation.generation))}
          >
            {busy ? "Checking the page…" : "Use the page I have open"}
          </CinemaButton>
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
        <p className="text-white/60">
          Not available on this page: {negotiation.missingOperations.join(", ")}. Play and pause stay
          manual for those.
        </p>
      )}

      {error && (
        <p role="alert" className="text-amber-200/90">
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
    return <p role="status">Waiting for the other participant to choose a player.</p>;
  }
  const timeline =
    negotiation.timeline && typeof negotiation.timeline === "object"
      ? `Durations differ by ${String(
          Math.round(
            Math.abs(
              negotiation.timeline.differs.hostMs - negotiation.timeline.differs.guestMs,
            ) / 1000,
          ),
        )}s.`
      : null;

  switch (negotiation.compatibility) {
    case "verified":
      return negotiation.automatic === "full" ? (
        <p role="status" className="text-emerald-200/90">
          Verified — this page is the same source, so play, pause and seeking stay together.
        </p>
      ) : (
        <p role="status">
          Verified — same source, but {timeline ?? "the timelines do not line up exactly"}. The room
          keeps a limited, labeled synchronization.
        </p>
      );
    case "metadataMatchNeedsConfirmation":
      return (
        <p role="status">
          Likely the same movie, but {source?.fingerprint ? "the page gives no stable identifier" : "this site exposes no stable identifier"}.
          Duration is not proof on its own{source?.durationMs ? ` (${String(Math.round(source.durationMs / 60000))} min both sides)` : ""}, so
          confirm only if you are looking at the same film.
        </p>
      );
    case "mismatch":
      return (
        <p role="alert" className="text-amber-200/90">
          Different content. These two pages are not showing the same movie, and Movie Party will not
          pretend otherwise — no confirmation can turn this into a match.
        </p>
      );
    case "liveUnseekable":
      return (
        <p role="status">
          Live or unseekable source. Playback can be started together, but there is nothing to seek
          to, so synchronization is manual.
        </p>
      );
    case "missingPlayer":
      return (
        <p role="status">
          No player found on your page. Some sites only create one after a click, or draw it on a
          canvas Movie Party cannot inspect.
        </p>
      );
    case "unsupportedControl":
      return (
        <p role="status">
          The player is there but cannot be controlled automatically. Playback stays manual.
        </p>
      );
    default:
      return <p role="status">{negotiation.message ?? "Comparing this page with the shared source."}</p>;
  }
}

function evidenceLine(source: NonNullable<AppSnapshot["provider"]["genericMedia"]>["source"]): string {
  if (!source) return "no detail";
  const parts = [`fingerprint ${source.fingerprint ?? "unavailable"}`];
  if (source.durationMs) parts.push(`${String(Math.round(source.durationMs / 60000))} min`);
  if (source.live) parts.push("live");
  return parts.join(", ");
}

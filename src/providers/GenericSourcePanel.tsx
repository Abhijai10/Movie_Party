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
import { websiteSupportLabel } from "./genericMediaLabel";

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
  const [local, setLocal] = useState("");
  if (snapshot.provider.mode !== "GENERIC_LINK") return null;

  const media = snapshot.provider.genericMedia ?? null;
  const source = media?.source ?? null;
  const negotiation = media?.negotiation ?? null;
  const shareable = shareableAddress(source);
  const websiteCopy = websiteSupportLabel(media?.website);

  if (!source) {
    return isHost ? (
      <section aria-label="Shared page" className="space-y-2 text-sm mp-text-secondary">
        <p className="text-[11px] tracking-[0.28em] uppercase mp-text-muted">Shared page</p>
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
      <section aria-label="Shared page" className="space-y-2 text-sm mp-text-secondary">
        <p className="text-[11px] tracking-[0.28em] uppercase mp-text-muted">Shared page</p>
        <p role="status">
          {source.destination.host} is described for this room — {evidenceLine(source)}. Editing
          generation {source.generation}.
        </p>
        {source.manualSync && (
          <p className="mp-text-secondary">
            This player cannot be fully driven, so the room runs in limited synchronization.
          </p>
        )}
        {websiteCopy && <p className="mp-text-secondary">{websiteCopy}</p>}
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
    <section aria-label="Shared source" className="space-y-3 text-sm mp-text-fg">
      <p className="text-[11px] tracking-[0.28em] uppercase mp-text-muted">Shared source</p>
      <p className="mp-text-secondary">
        The other participant is watching <span className="mp-text-fg">{source.destination.host}</span>
        {source.title ? ` · ${source.title}` : ""}
      </p>

      {websiteCopy && <p className="mp-text-secondary">{websiteCopy}</p>}

      <Verdict negotiation={negotiation} source={source} />

      {negotiation?.needsReinspection && negotiation.phase !== "offered" && (
        <p className="mp-text-secondary">The page changed. Checking it again before anything is driven.</p>
      )}

      {negotiation?.phase === "offered" && (
        <>
          {shareable ? (
            <>
              <p className="mp-text-secondary">
                The other participant shared this page&apos;s address. Movie Party opens it in your
                browser only when you press the button below, and a shared address never carries a
                sign-in, a token or a query.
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
              The other participant&apos;s link cannot be shared safely — it is signed, private to
              their session, or on their own network. Open the same movie yourself and use the page
              you have; Movie Party never receives your sign-in or a link containing one.
            </p>
          )}
          <p className="mp-text-secondary">
            {shareable
              ? "Or use a page you already have open."
              : "Use the address you have on this device, or the page already open in your browser."}
          </p>
          <form
            className="flex flex-wrap items-center gap-2"
            onSubmit={(event) => {
              event.preventDefault();
              if (!local.trim()) return;
              void run(() => openGenericSourceLocally(local.trim()));
            }}
          >
            <label className="flex-1 text-xs mp-text-secondary" htmlFor="generic-local-address">
              Address on this device
              <input
                id="generic-local-address"
                className="mt-1 w-full rounded border mp-border-border mp-bg-surface px-3 py-2 text-sm mp-text-fg"
                value={local}
                onChange={(event) => {
                  setLocal(event.target.value);
                }}
                placeholder="https://…"
                autoComplete="off"
                spellCheck={false}
              />
            </label>
            <CinemaButton
              variant={shareable ? "ghost" : "primary"}
              className="px-6 py-2 text-xs"
              disabled={busy || local.trim().length === 0}
              onClick={() =>
                void run(() => openGenericSourceLocally(local.trim()))
              }
            >
              {busy ? "Opening…" : "Open this address"}
            </CinemaButton>
          </form>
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
            An address you type stays on this device: it is never stored, sent to the other
            participant or included in the shared description.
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
        <p role="status" className="mp-text-success">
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
        <p role="alert" className="mp-text-warning">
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

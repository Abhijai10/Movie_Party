import { useState } from "react";
import {
  discoverGenericMedia,
  selectGenericMedia,
  type AppSnapshot,
} from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import { genericCandidateLabel } from "./genericMediaLabel";

/**
 * M6A: the generic room's page exposes one or more media elements; this panel
 * reports what the adapter found and lets the host pick when the choice is not
 * obvious. Commands address the chosen element by token, so a page that moves
 * its player around cannot silently redirect playback to an advert.
 */
export function GenericMediaChooser({
  snapshot,
  onSnapshot,
}: {
  snapshot: AppSnapshot;
  onSnapshot: (next: AppSnapshot) => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const media = snapshot.provider.genericMedia ?? null;
  if (snapshot.provider.mode !== "GENERIC_LINK") return null;

  const run = async (action: () => Promise<AppSnapshot>) => {
    setBusy(true);
    setError(null);
    try {
      onSnapshot(await action());
    } catch (failure) {
      setError(
        failure instanceof Error && failure.message
          ? failure.message
          : "Could not inspect the page.",
      );
    } finally {
      setBusy(false);
    }
  };

  const phase = media?.phase ?? "SEARCHING";
  const searching = busy || phase === "SEARCHING";
  const message = media?.message ?? null;

  return (
    <section aria-label="Website playback" className="space-y-3 text-sm text-white/80">
      <p className="text-[11px] tracking-[0.28em] uppercase text-white/50">Website playback</p>

      {phase === "READY" && media?.selected ? (
        <p role="status">Using this page&apos;s player.</p>
      ) : phase === "AMBIGUOUS" ? (
        <p role="status">
          {message ?? "Several players were found on this page. Choose the one showing the movie."}
        </p>
      ) : searching ? (
        <p role="status">Looking for the player on this page…</p>
      ) : (
        <p role="status">
          {message ?? "This page does not report a playable video or audio element."}
        </p>
      )}

      {phase === "EMPTY" && (
        <p className="text-white/60">
          Start the movie on the page, then check again. Some sites only create the player after a
          click.
        </p>
      )}

      {phase === "UNAVAILABLE" && (
        <p className="text-white/60">
          The managed browser is not open on this link. Reopen it from the room, then check again.
        </p>
      )}

      {phase === "READY" && message && <p className="text-white/60">{message}</p>}

      {phase === "AMBIGUOUS" && media ? (
        <ul className="flex flex-col gap-2">
          {media.candidates.map((candidate) => (
            <li key={candidate.token}>
              <CinemaButton
                variant="ghost"
                className="w-full px-6 text-xs"
                disabled={busy}
                onClick={() => void run(() => selectGenericMedia(candidate.token))}
              >
                {genericCandidateLabel(candidate)}
              </CinemaButton>
            </li>
          ))}
        </ul>
      ) : null}

      {phase !== "AMBIGUOUS" && (
        <CinemaButton
          variant="ghost"
          className="px-6 py-2 text-xs"
          disabled={busy}
          onClick={() => void run(discoverGenericMedia)}
        >
          {searching ? "Checking…" : phase === "READY" ? "Choose a different player" : "Check the page again"}
        </CinemaButton>
      )}

      {error && (
        <p role="alert" className="text-amber-200/90">
          {error}
        </p>
      )}
    </section>
  );
}

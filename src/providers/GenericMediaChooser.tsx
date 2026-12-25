import { providerStackClass, sectionEyebrowClass } from "../components/mp/classTokens";
import { useState } from "react";
import {
  discoverGenericMedia,
  selectGenericMedia,
  type AppSnapshot,
} from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import { genericCandidateLabel, websiteSupportLabel } from "./genericMediaLabel";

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
  const websiteCopy = websiteSupportLabel(media?.website);

  return (
    <section aria-label="Website playback" className={providerStackClass}>
      <p className={sectionEyebrowClass}>Website playback</p>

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

      {websiteCopy && (
        <p className="mp-text-secondary" data-testid="website-support-label">
          {websiteCopy}
        </p>
      )}

      {phase === "EMPTY" && (
        <p className="mp-text-secondary">
          Start the movie on the page, then check again. Some sites only create the player after a
          click.
        </p>
      )}

      {phase === "UNAVAILABLE" && (
        <p className="mp-text-secondary">
          The managed browser is not open on this link. Reopen it from the room, then check again.
        </p>
      )}

      {phase === "READY" && message && <p className="mp-text-secondary">{message}</p>}

      {/* Every discovered player stays reachable: in a generic room the page can
          swap elements at any time, and re-committing the current one is a
          no-op, so the host can switch without another discovery round-trip. */}
      {media && media.candidates.length > 0 ? (
        <ul className="flex flex-col gap-2">
          {media.candidates.map((candidate) => {
            const current = candidate.token === media.selected;
            return (
              <li key={candidate.token}>
                <CinemaButton
                  variant="ghost"
                  className="w-full px-6 text-xs"
                  disabled={busy}
                  onClick={() => void run(() => selectGenericMedia(candidate.token))}
                >
                  {genericCandidateLabel(candidate)}
                  {current ? " · current" : ""}
                </CinemaButton>
              </li>
            );
          })}
        </ul>
      ) : null}

      <CinemaButton
        variant="ghost"
        className="px-6 py-2 text-xs"
        disabled={busy}
        onClick={() => void run(discoverGenericMedia)}
      >
        {busy ? "Checking…" : "Check the page again"}
      </CinemaButton>

      {error && (
        <p role="alert" className="mp-text-warning">
          {error}
        </p>
      )}
    </section>
  );
}

import { useState } from "react";
import { openOfficialProviderSite, type AppSnapshot } from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import { openManagedYoutubeFallback, setYoutubeDriver } from "./YoutubeRuntime";
import { youtubeError } from "./types";

export function YoutubeSlot() {
  return (
    <div className="youtube-player-slot" data-youtube-slot aria-label="YouTube player area">
      <p>The YouTube player appears here when fully visible. Keep call and chat beside it.</p>
    </div>
  );
}
export function YoutubePanel({
  snapshot,
  onSnapshot,
}: {
  snapshot: AppSnapshot;
  onSnapshot: (next: AppSnapshot) => void;
}) {
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const youtube = snapshot.youtube;
  const selection = snapshot.providerContent?.selection;
  if (
    snapshot.privacyMode ||
    !youtube ||
    (!youtube.previewVideoId && selection?.provider !== "youtube")
  )
    return null;
  const message = youtube.managedFallback ? null : youtubeError(youtube.error);
  const room = snapshot.room.roomId;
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
    <section className="youtube-panel" aria-label="YouTube playback details">
      {youtube.metadata?.thumbnail && (
        <img
          width="120"
          height="70"
          src={youtube.metadata.thumbnail}
          alt={`Thumbnail for ${youtube.metadata.title}`}
          referrerPolicy="no-referrer"
        />
      )}
      <h2>{youtube.metadata?.title ?? selection?.title ?? "Check the YouTube video"}</h2>
      <p>{youtube.metadata?.channel ?? "Channel details are not available yet"} · YouTube</p>
      {message && <p role="alert">{message}</p>}
      <p>
        {youtube.previewVideoId
          ? "Play the video once, then pause to confirm the exact title."
          : youtube.managedFallback
            ? "Optional browser mode. Video is outside Movie Party. Play and pause in managed Chromium to prepare; wait for Movie Party to confirm Ready."
            : "Play and pause the official player before marking Ready. YouTube controls ads and availability."}
      </p>
      {!youtube.enabled && !youtube.previewVideoId && (
        <CinemaButton
          disabled={busy}
          onClick={() => {
            run(() => setYoutubeDriver().then(onSnapshot), "Could not restart the in-app player.");
          }}
        >
          Use in-app YouTube player
        </CinemaButton>
      )}
      {youtube.canOpenManagedFallback && room && selection && (
        <CinemaButton
          variant="neutral"
          disabled={busy}
          onClick={() => {
            run(
              () => openManagedYoutubeFallback(room, selection).then(onSnapshot),
              "Managed Chromium could not open this video. Retry in Cinema or open YouTube separately.",
            );
          }}
        >
          Switch to managed Chromium
        </CinemaButton>
      )}
      <p>Prefer your own browser? Opening YouTube separately won’t sync its controls.</p>
      <CinemaButton
        variant="neutral"
        disabled={busy}
        onClick={() => {
          run(
            () =>
              openOfficialProviderSite(
                "youtube",
                selection?.canonical_url ??
                  (youtube.previewVideoId
                    ? "https://www.youtube.com/watch?v=" + youtube.previewVideoId
                    : undefined),
              ),
            "Could not open YouTube.",
          );
        }}
      >
        Open YouTube separately
      </CinemaButton>
      {error && <p role="alert">{error}</p>}
    </section>
  );
}

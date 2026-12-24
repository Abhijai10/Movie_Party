import { useState } from "react";
import { commandErrorMessage, supplyDirectVideo, type AppSnapshot } from "../../backend/appRuntime";
import { VideoLinkForm } from "./VideoLinkForm";

export function DirectVideoLink({ room, onSnapshot }: {
  room?: NonNullable<AppSnapshot["directVideo"]>;
  onSnapshot: (snapshot: AppSnapshot) => void;
}) {
  const [error, setError] = useState("");
  const [checking, setChecking] = useState(false);
  const busy = checking || room?.checking === true;
  return <section className="rounded-xl border mp-border-rule mp-bg-wash px-4 py-3">
    <VideoLinkForm busy={busy} label={room ? "Paste your video link" : "Public HTTPS page"}
      button={busy ? "Checking…" : room ? "Check link" : "Open in my browser"}
      onLink={(url) => {
        setChecking(true);
        setError("");
        void supplyDirectVideo(url, !room).then(onSnapshot).catch((reason: unknown) => {
          setError(commandErrorMessage(reason, "Could not check this link."));
        }).finally(() => { setChecking(false); });
      }} />
    <p className="mp-text-muted text-xs mt-2">{room
      ? room.mediaId.startsWith("direct-v3:") || room.mediaId.startsWith("direct-v4:")
        ? "Use your own MP4 or WebM link. The entire file must match the verified SHA-256 before Ready."
        : room.mediaId.startsWith("direct-v5:")
          ? "Paste your own link to the same clear, on-demand playlist. Movie Party checks sampled fragments and their timing before Ready."
          : "Use your own MP4 or WebM link for the same version. The app compares sampled bytes and the timeline, not the whole-file hash."
      : "Video plays outside Movie Party. Verify your own access, edition and ads; sign in again if needed. Match playback by hand; chat and calls stay here."}</p>
    {error && <p role="alert" className="mp-text-danger text-sm mt-2">{error}</p>}
  </section>;
}

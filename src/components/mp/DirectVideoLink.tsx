import { useState } from "react";
import { commandErrorMessage, supplyDirectVideo, type AppSnapshot } from "../../backend/appRuntime";
import { VideoLinkForm } from "./VideoLinkForm";

export function DirectVideoLink({ room, onSnapshot }: {
  room: NonNullable<AppSnapshot["directVideo"]>;
  onSnapshot: (snapshot: AppSnapshot) => void;
}) {
  const [error, setError] = useState("");
  const [checking, setChecking] = useState(false);
  const busy = checking || room.checking;
  return <section className="rounded-xl border mp-border-rule mp-bg-wash px-4 py-3">
    <VideoLinkForm busy={busy} label="Paste your video link" button={busy ? "Checking…" : "Check link"}
      onLink={(url) => {
        setChecking(true);
        setError("");
        void supplyDirectVideo(url).then(onSnapshot).catch((reason: unknown) => {
          setError(commandErrorMessage(reason, "Could not check this video link."));
        }).finally(() => { setChecking(false); });
      }} />
    <p className="mp-text-muted text-xs mt-2">Use your MP4 link for the same movie. It stays on this device.</p>
    {error && <p role="alert" className="mp-text-danger text-sm mt-2">{error}</p>}
  </section>;
}

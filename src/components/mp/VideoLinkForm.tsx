import { useState } from "react";
import { CinemaButton } from "./CinemaButton";

/** One form and one submit path for locally supplied links. */
export function VideoLinkForm({ busy, label, button, onLink }: {
  busy: boolean;
  label: string;
  button: string;
  onLink: (url: string) => void;
}) {
  const [url, setUrl] = useState("");
  return <form className="flex items-end flex-wrap gap-2" onSubmit={(event) => {
    event.preventDefault();
    if (!busy && url.trim()) onLink(url.trim());
  }}>
    <label className="flex-1 text-xs mp-text-secondary">
      {label}
      <input className="mp-input w-full mt-1" type="url" maxLength={8192}
        autoComplete="off" spellCheck={false} required value={url}
        onChange={(event) => { setUrl(event.target.value); }} />
    </label>
    <CinemaButton type="submit" size="settings" disabled={busy || !url.trim()}>{button}</CinemaButton>
  </form>;
}

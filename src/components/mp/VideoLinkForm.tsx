import { useState } from "react";
import { useResolvedLink, type LinkIntent, type LinkAction, type RoomLinkScope } from "../../providers/pasteLink";
import { CinemaButton } from "./CinemaButton";

/** One form and one submit path for locally supplied links. */
export function VideoLinkForm({ busy, label, button, onLink, onEdit, intent, action, context, scope }: {
  busy: boolean;
  label: string;
  button: string;
  onLink: (url: string) => void;
  onEdit?: () => void;
  intent: LinkIntent;
  action: LinkAction;
  context?: string;
  scope?: RoomLinkScope;
}) {
  const [url, setUrl] = useState("");
  const { decision, hint } = useResolvedLink(url, intent, Boolean(url.trim()), context, scope);
  const allowed = !busy && decision?.actions.includes(action);
  return <form className="flex items-end flex-wrap gap-2" onSubmit={(event) => {
    event.preventDefault();
    if (allowed && url.trim()) onLink(url.trim());
  }}>
    <label className="flex-1 text-xs mp-text-secondary">
      {label}
      <input className="mp-input w-full mt-1" type="url" maxLength={8192}
        autoComplete="off" spellCheck={false} required value={url}
        onChange={(event) => { setUrl(event.target.value); onEdit?.(); }} />
    </label>
    <CinemaButton type="submit" size="settings" disabled={!allowed}>{button}</CinemaButton>
    {url.trim() && <p role="status" className="mp-text-muted text-xs basis-full">{hint}</p>}
  </form>;
}

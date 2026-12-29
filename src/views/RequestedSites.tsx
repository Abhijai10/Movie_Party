import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { commandErrorMessage } from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import { requestedSiteCopy, requestedSiteRows, type RequestedSiteRow } from "../providers/requestedSiteStatus";
type Edit = { op: "list" } | { op: "add" | "remove"; homepage: string };
const edit = (change: Edit) => invoke<unknown>("requested_site_statuses", { edit: change }).then(requestedSiteRows);
export function RequestedSites() {
  const [sites, setSites] = useState<RequestedSiteRow[]>([]),
    [url, setUrl] = useState(""),
    [busy, setBusy] = useState(true),
    [notice, say] = useState("");
  const live = useRef(false);
  const request = useRef<object | null>(null);
  useEffect(() => {
    live.current = true;
    const owner = {};
    request.current = owner;
    edit({ op: "list" })
      .then(
        (v) => { if (live.current && request.current === owner) setSites(v); },
        () => { if (live.current && request.current === owner) say("Cannot read saved sites."); },
      )
      .finally(() => {
        if (live.current && request.current === owner) { request.current = null; setBusy(false); }
      });
    return () => { live.current = false; request.current = null; };
  }, []);
  async function save(op: "add" | "remove", homepage: string) {
    if (!live.current || request.current) return;
    const owner = {};
    request.current = owner;
    setBusy(true);
    say("");
    try {
      const next = await edit({ op, homepage });
      if (!live.current || request.current !== owner) return;
      setSites(next);
      if (op === "add") setUrl("");
      say(op === "add" ? "Saved on this device." : "Removed.");
    } catch (e) {
      if (live.current && request.current === owner) say(typeof e === "string" ? e : commandErrorMessage(e, "Could not save the change."));
    } finally {
      if (live.current && request.current === owner) { request.current = null; setBusy(false); }
    }
  }
  return (
    <section aria-label="Requested websites" className="space-y-2">
      <h3 className="text-base mp-text-fg">Requested websites</h3>
      <p className="text-xs mp-text-muted">
        Saved on this device only. Sites are not contacted or enabled for Cinema.
      </p>
      <form
        className="flex flex-wrap items-end gap-2"
        onSubmit={(e) => {
          e.preventDefault();
          if (!busy && url) void save("add", url);
        }}
      >
        <label className="min-w-0 text-sm mp-text-secondary">
          HTTPS homepage{" "}
          <input
            className="block w-full rounded-lg border mp-border-rule mp-bg-canvas px-3 py-2 mp-text-fg"
            type="url"
            maxLength={300}
            placeholder="https://…"
            required
            value={url}
            onChange={(e) => {
              setUrl(e.target.value);
            }}
            autoComplete="off"
            spellCheck={false}
          />
        </label>{" "}
        <CinemaButton type="submit" size="settings" variant="neutral" disabled={busy || !url}>
          Save site
        </CinemaButton>
      </form>
      <ul>
        {sites.map((s) => (
          <li className="flex items-start justify-between gap-3 py-2 border-b mp-border-rule last:border-b-0" key={s.homepage}>
            <div className="min-w-0 space-y-1">
              <p className="break-all text-sm mp-text-fg">{s.homepage}</p>
              <p className="text-xs font-semibold mp-text-secondary">{requestedSiteCopy[s.route].label}</p>
              <p className="text-xs mp-text-muted leading-relaxed">{requestedSiteCopy[s.route].detail}</p>
            </div>{" "}
            <CinemaButton
              size="settings"
              variant="ghost"
              disabled={busy}
              aria-label={"Remove " + s.homepage}
              onClick={() => {
                void save("remove", s.homepage);
              }}
            >
              Remove
            </CinemaButton>
          </li>
        ))}
      </ul>
      <p role="status">{notice}</p>
    </section>
  );
}

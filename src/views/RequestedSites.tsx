import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { commandErrorMessage } from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
type Edit = { op: "list" } | { op: "add" | "remove"; homepage: string };
const edit = (change: Edit) => invoke<string[]>("requested_sites", { edit: change });
export function RequestedSites() {
  const [sites, setSites] = useState<string[]>([]),
    [url, setUrl] = useState(""),
    [busy, setBusy] = useState(true),
    [notice, say] = useState("");
  useEffect(() => {
    let live = true;
    edit({ op: "list" })
      .then(
        (v) => {
          if (live) setSites(v);
        },
        () => {
          if (live) say("Cannot read saved sites.");
        },
      )
      .finally(() => {
        if (live) setBusy(false);
      });
    return () => {
      live = false;
    };
  }, []);
  async function save(op: "add" | "remove", homepage: string) {
    setBusy(true);
    say("");
    try {
      setSites(await edit({ op, homepage }));
      if (op === "add") setUrl("");
      say(op === "add" ? "Saved on this device." : "Removed.");
    } catch (e) {
      say(typeof e === "string" ? e : commandErrorMessage(e, "Could not save the change."));
    } finally {
      setBusy(false);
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
          <li className="flex items-center justify-between gap-2" key={s}>
            <span className="min-w-0 break-all text-sm mp-text-secondary">{s}</span>{" "}
            <CinemaButton
              size="settings"
              variant="ghost"
              disabled={busy}
              aria-label={"Remove " + s}
              onClick={() => {
                void save("remove", s);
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

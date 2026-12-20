import { useEffect, useRef, useState } from "react";
import { CinemaButton } from "../components/mp/CinemaButton";
import type { ProviderCapability, ProviderDestination, ProviderResume } from "../backend/appRuntime";
import { browserChoice, readBrowserPreferences, type BrowserPreferences } from "../backend/browserPreferences";
import {
  discoveryAvailability, offerLabels, readWatchRegion, rememberWatchRegion, searchDiscovery, watchRegions,
  type Availability, type DiscoveryTitle, type Lookup,
} from "../home/tmdbDiscovery";
import {
  canCreateSelectedContent, createContentQueue, getProviderContent, prepareProviderContent,
  type ContentChooserSnapshot,
} from "../providers/contentChooser";
import type { CreatePartyRequest } from "./CreatePartyView";

type Props = {
  capabilities: ProviderCapability[];
  resume: ProviderResume | null;
  onOpenProvider: (id: string, destination?: ProviderDestination) => Promise<boolean>;
  onCreateParty: (request: CreatePartyRequest) => Promise<boolean>;
  creating: boolean;
};

const notice = {
  "missing-key": "Add a TMDB key in Settings, or use a browser tab.",
  offline: "TMDB is offline.",
  limited: "TMDB is busy. Try again shortly.",
  unauthorized: "Check your TMDB key in Settings.",
  unavailable: "Could not get results from TMDB.",
  cancelled: "",
  stale: "Saved results. Availability may differ.",
  ok: "",
} as const;

const names = typeof Intl.DisplayNames === "function" ? new Intl.DisplayNames(["en"], { type: "region" }) : null;
const regions = watchRegions.map((id) => ({ id, name: names?.of(id) ?? id }))
  .sort((a, b) => a.name.localeCompare(b.name));

export function StreamingCredits() {
  return <p className="tmdb-attribution">
    <a href="https://www.themoviedb.org/" target="_blank" rel="noreferrer"><img src="/tmdb-attribution.svg" width="84" alt="TMDB" /></a>
    This product uses the TMDB API but is not endorsed or certified by TMDB.
    Streaming availability by <a href="https://www.justwatch.com/" target="_blank" rel="noreferrer">JustWatch</a>.
  </p>;
}

export function StreamingPartySetup({ capabilities, resume, onOpenProvider, onCreateParty, creating }: Props) {
  const queue = useRef(createContentQueue());
  const [query, setQuery] = useState("");
  const [region, setRegion] = useState(readWatchRegion);
  const [title, setTitle] = useState<DiscoveryTitle | null>(null);
  const [results, setResults] = useState<Lookup<DiscoveryTitle[]> | null>(null);
  const [availability, setAvailability] = useState<Lookup<Availability> | null>(null);
  const [retry, setRetry] = useState(0);
  const [provider, setProvider] = useState(resume?.providerId ?? "");
  const [opened, setOpened] = useState(false);
  const [busy, setBusy] = useState(false);
  const [snapshot, setSnapshot] = useState<ContentChooserSnapshot | null>(null);
  const [noticeText, setNotice] = useState("");
  const [prefs, setPrefs] = useState<BrowserPreferences | null>(null);

  useEffect(() => {
    let active = true;
    void readBrowserPreferences().then((next) => { if (active) setPrefs(next); }).catch(() => undefined);
    return () => { active = false; };
  }, []);
  useEffect(() => {
    if (resume || title || query.trim().length < 2) return;
    const request = new AbortController();
    const wait = window.setTimeout(() => {
      void searchDiscovery(query, { signal: request.signal }).then((next) => {
        if (!request.signal.aborted) setResults(next);
      });
    }, 300);
    return () => { window.clearTimeout(wait); request.abort(); };
  }, [query, title, retry, resume]);
  useEffect(() => {
    if (!title || !region) return;
    const request = new AbortController();
    void discoveryAvailability(title, region, { signal: request.signal }).then((next) => {
      if (!request.signal.aborted) setAvailability(next);
    });
    return () => { request.abort(); };
  }, [title, region, retry]);
  useEffect(() => {
    if (!opened || busy || creating) return;
    let active = true;
    let timer: number;
    async function read() {
      try {
        const next = await queue.current(() => getProviderContent(provider));
        if (active) setSnapshot(next);
      } catch {
        if (active) setSnapshot(null);
      } finally {
        if (active) timer = window.setTimeout(() => { void read(); }, 1_300);
      }
    }
    void read();
    return () => { active = false; window.clearTimeout(timer); };
  }, [opened, busy, creating, provider]);

  const currentLookup = title ? availability : results;
  const offers = availability && "data" in availability ? availability.data.offers : [];
  const matches = results && "data" in results ? results.data : [];
  const providerName = capabilities.find((entry) => entry.id === provider)?.displayName ?? provider;
  const tab = snapshot?.tabs.find((entry) => entry.targetId === snapshot.suggestedTargetId);
  const ready = tab != null && canCreateSelectedContent(snapshot, tab, true) && tab.player?.paused === true
    && !tab.player.seeking && !tab.player.ended
    && (resume == null || Math.abs(tab.player.positionMs - resume.positionMs) <= 1_500);
  const clearProvider = () => {
    setOpened(false); setSnapshot(null); setProvider(""); setNotice("");
  };
  const run = async (work: () => Promise<void>) => {
    setBusy(true);
    setNotice("");
    try { await queue.current(work); }
    catch (cause) { setNotice(cause instanceof Error ? cause.message : String(cause)); }
    finally { setBusy(false); }
  };

  return (
    <section className="provider-chooser streaming-setup" aria-label="Streaming party setup">
      <h2 className="pc-title">{resume ? "Resume a streaming title" : "Find a title"}</h2>
      {!resume && !title && (
        <>
          <label className="pc-label" htmlFor="stream-search">Movie or TV show</label>
          <input id="stream-search" className="mp-form-field" type="search" maxLength={120} value={query}
            placeholder="Title or series name"
            onChange={(event) => { setResults(null); setQuery(event.target.value); }} />
          {query.trim().length >= 2 && <p role="status" className="pc-help">
            {results ? notice[results.status] || (matches.length === 0 ? "No matches. Try another title." : "") : "Searching TMDB…"}
          </p>}
          <ul className="streaming-options" aria-label="Matching titles">
            {matches.map((item) => <li key={item.kind + String(item.id)}>
              <button type="button" className="streaming-choice" onClick={() => {
                setTitle(item); setAvailability(null); clearProvider();
              }}>
                {item.poster && <img src={item.poster} loading="lazy" referrerPolicy="no-referrer" alt="" />}
                <span>{item.title}<small>{item.kind === "tv" ? "TV show" : "Movie"} · {item.year ?? "Year unavailable"}</small></span>
              </button>
            </li>)}
          </ul>
        </>
      )}
      {title && (
        <>
          <div className="provider-chooser-actions">
            <strong>{title.title} {title.year ? "(" + title.year + ")" : ""}</strong>
            <CinemaButton size="settings" variant="ghost" disabled={busy || creating} onClick={() => {
              setTitle(null); setResults(null); setAvailability(null); clearProvider();
            }}>Change title</CinemaButton>
          </div>
          <label className="pc-label" htmlFor="stream-region">Your viewing region</label>
          <select id="stream-region" className="mp-form-field" value={region} disabled={busy || creating}
            onChange={(event) => {
              setRegion(event.target.value); rememberWatchRegion(event.target.value);
              setAvailability(null); clearProvider();
            }}>
            <option value="">Choose a region</option>
            {regions.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
          </select>
          <p role="status" className="pc-help">{region
            ? availability
              ? notice[availability.status] || (offers.length ? "Select a service. Access may vary." : "No offers for this region.")
              : "Checking availability…"
            : "Choose your region."}</p>
          {availability && "data" in availability && availability.data.listing && (
            <a href={availability.data.listing} target="_blank" rel="noreferrer">Regional listing on TMDB</a>
          )}
          <ul className="streaming-options" aria-label="Where to watch">
            {offers.map((entry) => {
              const supported = entry.adapter != null && capabilities.some((item) => item.id === entry.adapter);
              return <li key={entry.kind + String(entry.id)}>
                {supported ? <button type="button" className="streaming-choice" aria-pressed={provider === entry.adapter}
                  disabled={busy || creating} onClick={() => {
                    clearProvider(); setProvider(entry.adapter ?? "");
                  }}>{entry.name}<small>{offerLabels[entry.kind]}</small></button>
                  : <span className="streaming-choice">{entry.name}<small>{offerLabels[entry.kind]} · No Movie Party integration</small></span>}
              </li>;
            })}
          </ul>
        </>
      )}
      {currentLookup && !("data" in currentLookup) &&
        <CinemaButton size="settings" variant="neutral" onClick={() => {
          setResults(null); setAvailability(null); setRetry((n) => n + 1);
        }}>Retry {title ? "availability" : "search"}</CinemaButton>}
      {resume && <p>Resume <strong>{resume.title}</strong> at {Math.floor(resume.positionMs / 60_000)}:{String(Math.floor(resume.positionMs / 1000) % 60).padStart(2, "0")}.</p>}
      {provider && (
        <section className="provider-chooser-find" aria-label="Prepare browser playback">
          <h3>{providerName}</h3>
          <p className="pc-help">Watch in your browser. Controls, chat and calls stay here.
            {prefs && provider !== "youtube" && prefs.confirmedSetup[provider] !== browserChoice(prefs, provider)
              ? " Sign in there if asked." : " Each viewer uses their own access."}
          </p>
          <CinemaButton size="settings" disabled={busy || creating} onClick={() => {
            void run(async () => {
              setOpened(false); setSnapshot(null);
              const ok = await onOpenProvider(provider, resume ? { directUrl: resume.url } : { title: title?.title });
              if (ok) setOpened(true);
              else setNotice("Browser did not open. Check setup.");
            });
          }}>{opened ? "Open browser again" : "Open " + providerName}</CinemaButton>
          {opened && <>
            <p role="status" className="pc-help">{snapshot?.issue ?? tab?.issue
              ?? (tab ? tab.title : "Open a video. In the extension, select its tab.")}</p>
            {tab && <p className="pc-help">{tab.playbackReady ? tab.player?.paused ? "Video paused" : "Confirm to pause the video." : "Waiting for video"}</p>}
            <CinemaButton size="settings" variant="neutral" disabled={busy || creating || !tab?.playbackReady || ready}
              onClick={() => {
                if (!tab) return;
                void run(async () => { setSnapshot(await prepareProviderContent(provider, tab.targetId, tab.selectionKey, resume?.sessionId)); });
              }}>{ready ? "Title confirmed" : "Confirm this title"}</CinemaButton>
            <CinemaButton size="settings" disabled={!ready || busy || creating} onClick={() => {
              if (!tab?.identity || !ready) return;
              void run(async () => { await onCreateParty({
                source: "provider", providerId: provider, url: tab.identity?.allowedUrl ?? "",
                selectionKey: tab.selectionKey, mode: "PROVIDER_SYNC", resumeId: resume?.sessionId,
              }); });
            }}>{creating ? "Creating party…" : "Create party"}</CinemaButton>
          </>}
        </section>
      )}
      {noticeText && <p role="alert">{noticeText}</p>}
      {!resume && <StreamingCredits />}
    </section>
  );
}

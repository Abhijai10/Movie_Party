import { useEffect, useState } from "react";
import { CinemaButton } from "../components/mp/CinemaButton";
import { openOfficialProviderSite, type ProviderCapability, type ProviderResume } from "../backend/appRuntime";
import { VideoLinkForm } from "../components/mp/VideoLinkForm";
import {
  discoveryAvailability, offerLabels, readWatchRegion, rememberWatchRegion, searchDiscovery, watchRegions,
  type Availability, type DiscoveryTitle, type Lookup,
} from "../home/tmdbDiscovery";
import type { CreatePartyRequest } from "./CreatePartyView";

type Props = {
  capabilities: ProviderCapability[];
  resume: ProviderResume | null;
  onCreateParty: (request: CreatePartyRequest) => Promise<boolean>;
  creating: boolean;
};

const notice = {
  "missing-key": "TMDB needs a key. Public YouTube links still work.",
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

export function StreamingPartySetup({ capabilities, resume, onCreateParty, creating }: Props) {
  const [query, setQuery] = useState("");
  const [region, setRegion] = useState(readWatchRegion);
  const [title, setTitle] = useState<DiscoveryTitle | null>(null);
  const [results, setResults] = useState<Lookup<DiscoveryTitle[]> | null>(null);
  const [availability, setAvailability] = useState<Lookup<Availability> | null>(null);
  const [retry, setRetry] = useState(0);
  const [provider, setProvider] = useState(resume?.providerId ?? "");
  const [noticeText, setNotice] = useState("");
  const [opening, setOpening] = useState(false);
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
  const currentLookup = title ? availability : results;
  const offers = availability && "data" in availability ? availability.data.offers : [];
  const matches = results && "data" in results ? results.data : [];
  const service = capabilities.find((entry) => entry.id === provider);
  const youtube = service?.playbackMethod === "YOUTUBE_EMBED";
  const clearProvider = () => { setProvider(""); setNotice(""); };
  const openOffice = async () => {
    setOpening(true); setNotice("");
    try { await openOfficialProviderSite(provider); }
    catch { setNotice("Could not open the provider site."); }
    finally { setOpening(false); }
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
            <CinemaButton size="settings" variant="ghost" disabled={creating || opening} onClick={() => {
              setTitle(null); setResults(null); setAvailability(null); clearProvider();
            }}>Change title</CinemaButton>
          </div>
          <label className="pc-label" htmlFor="stream-region">Your viewing region</label>
          <select id="stream-region" className="mp-form-field" value={region} disabled={creating || opening}
            onChange={(event) => {
              setRegion(event.target.value); rememberWatchRegion(event.target.value);
              setAvailability(null); clearProvider();
            }}>
            <option value="">Choose a region</option>
            {regions.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
          </select>
          <p role="status" className="pc-help">{region
            ? availability
              ? notice[availability.status] || (offers.length ? "Availability is not entitlement. Confirm the exact title on its service." : "No offers for this region.")
              : "Checking availability…"
            : "Choose your region."}</p>
          {availability && "data" in availability && availability.data.listing && (
            <a href={availability.data.listing} target="_blank" rel="noreferrer">Regional listing on TMDB</a>
          )}
          <ul className="streaming-options" aria-label="Where to watch">
            {offers.map((entry) => {
              const supported = capabilities.find((item) => item.id === entry.adapter);
              return <li key={entry.kind + String(entry.id)}>
                {supported ? <button type="button" className="streaming-choice" aria-pressed={provider === entry.adapter}
                  disabled={creating || opening} onClick={() => {
                    clearProvider(); setProvider(entry.adapter ?? "");
                  }}>{entry.name}<small>{offerLabels[entry.kind]} · {supported.playbackMethod === "EXTERNAL_ONLY" ? "Browser only" : "Eligible public embeds only"}</small></button>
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
      {resume && <p>Saved title: <strong>{resume.title}</strong>. Open it on its service; saved position isn't restored on this route.</p>}
      {service && !youtube && (
        <section aria-label="External streaming" className="provider-chooser-find">
          <h3>{service.displayName}</h3>
          <p className="pc-help">This service plays in your browser, not in Cinema. Find the exact title there; each viewer uses their own access.</p>
          <CinemaButton size="settings" variant="neutral" disabled={creating || opening} onClick={() => { void openOffice(); }}>Open official site</CinemaButton>
          <CinemaButton size="settings" disabled={creating || opening}
            onClick={() => { void onCreateParty({ source: "manualWebsite" }); }}>Start manual website room</CinemaButton>
        </section>
      )}
      {(!service || youtube) && (
        <section aria-label="Public YouTube video" className="provider-chooser-find">
          <h3>Play a public YouTube video in Cinema</h3>
          <p className="pc-help">Paste its exact link. Only eligible embeds play; sign-in, purchases or bypassing restrictions aren’t supported.</p>
          <VideoLinkForm busy={creating} label="YouTube video link" button="Check in room"
            onLink={(url) => { void onCreateParty({ source: "youtube", url }); }} />
        </section>
      )}
      {noticeText && <p role="alert">{noticeText}</p>}
      {!resume && <StreamingCredits />}
    </section>
  );
}

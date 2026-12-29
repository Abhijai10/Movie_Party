import { useEffect, useLayoutEffect, useMemo, useRef, useState } from "react";
import { CinemaButton } from "../components/mp/CinemaButton";
import { manualProviderConnection, type ManualProviderConnectionPending, type ManualProviderConnectionStep, type ManualProviderConnectionView, type ProviderCapability, type ProviderResume } from "../backend/appRuntime";
import { useResolvedLink } from "../providers/pasteLink";
import { VideoLinkForm } from "../components/mp/VideoLinkForm";
import {
  discoveryAvailability, discoveryEpisode, episodeNumber, offerKey, offerLabels,
  readWatchRegion, rememberWatchRegion, searchDiscovery, watchRegions,
  type Availability, type DiscoveryEpisode, type DiscoveryTitle, type Lookup,
} from "../home/tmdbDiscovery";
import type { CreatePartyRequest } from "./CreatePartyView";

type Props = {
  capabilities: ProviderCapability[];
  resume: ProviderResume | null;
  onCreateParty: (request: CreatePartyRequest) => Promise<boolean>;
  onPasteLink: () => void;
  creating: boolean;
};

const notice = {
  "missing-key": "Add a TMDB key in Settings → General (Discovery and posters). Local files and links still work.",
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

type LocalConnectionPhase = ManualProviderConnectionView["phase"] | "checking";
const localConnectionMessage: Record<LocalConnectionPhase, string> = {
  checking: "Checking the local website step…",
  websiteSessionUnverified: "Sign in on the service if needed, then return here. Movie Party can’t verify sign-in or title access.",
  cancelled: "Website step cancelled. No account was linked.",
  expired: "Website step expired. Open the title again or start a manual room.",
  unavailable: "Website step is unavailable or changed. Choose the current title again or check browser settings.",
  manualReturnConfirmed: "Return confirmed. Account and title access remain unverified.",
};
const retireLocalTicket = (ticket: string) => {
  // A stale continuation is local-only. Cancellation consumes only that
  // exact ticket and never launches a website or a party.
  void manualProviderConnection({ kind: "cancel", ticket }).catch(() => undefined);
};

export function StreamingCredits() {
  return <p className="tmdb-attribution">
    <a href="https://www.themoviedb.org/" target="_blank" rel="noreferrer"><img src="/tmdb-attribution.svg" width="84" alt="TMDB" /></a>
    This product uses the TMDB API but is not endorsed or certified by TMDB.
    Streaming availability by <a href="https://www.justwatch.com/" target="_blank" rel="noreferrer">JustWatch</a>.
  </p>;
}

export function StreamingPartySetup({ capabilities, resume, onCreateParty, onPasteLink, creating }: Props) {
  const [query, setQuery] = useState("");
  const [region, setRegion] = useState(readWatchRegion);
  const [title, setTitle] = useState<DiscoveryTitle | null>(null);
  const [results, setResults] = useState<Lookup<DiscoveryTitle[]> | null>(null);
  const [available, setAvailable] = useState<{ source: DiscoveryTitle | DiscoveryEpisode; region: string; result: Lookup<Availability> } | null>(null);
  const [retry, setRetry] = useState(0);
  const [selectedOffer, setSelectedOffer] = useState("");
  const [seasonInput, setSeasonInput] = useState("1");
  const [episodeInput, setEpisodeInput] = useState("1");
  const [episodeRequest, setEpisodeRequest] = useState<{ season: number; episode: number } | null>(null);
  const [episodeLookup, setEpisodeLookup] = useState<Lookup<DiscoveryEpisode> | null>(null);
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
    if (!title || !episodeRequest) return;
    const request = new AbortController();
    void discoveryEpisode(title, episodeRequest.season, episodeRequest.episode, { signal: request.signal }).then((next) => {
      if (!request.signal.aborted) setEpisodeLookup(next);
    });
    return () => { request.abort(); };
  }, [title, episodeRequest, retry]);
  const observedEpisode = episodeLookup && "data" in episodeLookup ? episodeLookup.data : null;
  const episode = observedEpisode?.seriesId === title?.id
    && observedEpisode?.season === episodeRequest?.season
    && observedEpisode?.episode === episodeRequest?.episode ? observedEpisode : null;
  const source = episodeRequest ? episode : title;
  const availability = available?.source === source && available.region === region ? available.result : null;
  useEffect(() => {
    if (!source || !region) return;
    const request = new AbortController();
    void discoveryAvailability(source, region, { signal: request.signal }).then((next) => {
      if (!request.signal.aborted) setAvailable({ source, region, result: next });
    });
    return () => { request.abort(); };
  }, [source, region, retry]);

  const currentLookup = title ? availability : results;
  const offers = availability && "data" in availability
    ? availability.data.offers : [];
  const matches = results && "data" in results ? results.data : [];
  const offer = offers.find((entry) => offerKey(entry) === selectedOffer);
  const service = capabilities.find((entry) => entry.id === offer?.adapter);
  const saved = useResolvedLink(resume?.url ?? "", resume?.providerId === "youtube" ? "officialYoutube" : "officialExternal", Boolean(resume), resume?.sessionId, undefined, resume?.providerId);
  const externalOffer = Boolean(service && offer && (
    service.playbackMethod === "EXTERNAL_ONLY" || !["free", "ads"].includes(offer.kind)
  ));
  // A->B->A is not the original selection. Never let an older async
  // completion create a new room after navigation, including an unmount.
  const owner = useMemo(() => [resume?.sessionId, resume?.url, source, selectedOffer, region, retry], [resume?.sessionId, resume?.url, source, selectedOffer, region, retry]);
  const live = useRef<object | null>(null);
  const held = useRef<{ owner: object; ticket: string } | null>(null);
  const activeOperation = useRef<object | null>(null);
  const [receipt, setReceipt] = useState<{ owner: object; view: ManualProviderConnectionPending } | null>(null);
  const [connection, setConnection] = useState<{ owner: object; phase: LocalConnectionPhase } | null>(null);
  useLayoutEffect(() => {
    live.current = owner;
    return () => {
      live.current = null;
      const previous = held.current;
      if (previous?.owner === owner) {
        held.current = null;
        retireLocalTicket(previous.ticket);
      }
    };
  }, [owner]);
  const pending = receipt?.owner === owner && held.current?.ticket === receipt.view.ticket ? receipt.view : null;
  const phase = connection?.owner === owner ? connection.phase : null;
  const clearReceipt = (retire: boolean) => {
    const previous = held.current;
    held.current = null;
    setReceipt(null);
    if (retire && previous) retireLocalTicket(previous.ticket);
  };
  useEffect(() => {
    if (!pending) return;
    const refresh = async () => {
      const current = held.current;
      if (!current || current.ticket !== pending.ticket) return;
      try {
        const next = await manualProviderConnection({ kind: "status", ticket: current.ticket });
        if (held.current !== current || live.current === null) return;
        if (next.phase === "websiteSessionUnverified") {
          setReceipt({ owner: current.owner, view: next });
        } else {
          held.current = null;
          setReceipt(null);
          setConnection({ owner: current.owner, phase: next.phase });
        }
      } catch {
        if (held.current !== current || live.current === null) return;
        held.current = null;
        setReceipt(null);
        retireLocalTicket(current.ticket);
        setConnection({ owner: current.owner, phase: "unavailable" });
      }
    };
    // Focus and expiry only revalidate the opaque local task. They never
    // infer login or initiate a room, even after a successful status read.
    const timer = window.setTimeout(() => { void refresh(); }, pending.remainingMs + 50);
    const focus = () => { void refresh(); };
    window.addEventListener("focus", focus);
    return () => { window.clearTimeout(timer); window.removeEventListener("focus", focus); };
  }, [pending]);
  const clearChoice = () => { setSelectedOffer(""); setNotice(""); };
  const clearEpisode = () => {
    setEpisodeRequest(null); setEpisodeLookup(null); clearChoice();
  };
  const openSite = async (step: ManualProviderConnectionStep) => {
    const at = live.current;
    if (at === null || activeOperation.current) return;
    const op = {};
    activeOperation.current = op;
    setOpening(true); setNotice("");
    setConnection({ owner, phase: "checking" });
    // Return/cancel owns this one ticket, so don't cancel it before sending
    // the requested operation. Starting another website supersedes the old.
    clearReceipt(step.kind !== "return" && step.kind !== "cancel");
    try {
      const result = await manualProviderConnection(step);
      if (live.current !== at) {
        if (result.phase === "websiteSessionUnverified") retireLocalTicket(result.ticket);
        return;
      }
      setConnection({ owner, phase: result.phase });
      if (step.kind === "return" && result.phase === "manualReturnConfirmed") {
        await onCreateParty({ source: "manualWebsite" });
      } else if (result.phase === "websiteSessionUnverified") {
        held.current = { owner, ticket: result.ticket };
        setReceipt({ owner, view: result });
      }
    } catch {
      if ("ticket" in step) retireLocalTicket(step.ticket);
      if (live.current === at) setConnection({ owner, phase: "unavailable" });
    } finally {
      if (activeOperation.current === op) {
        activeOperation.current = null;
        setOpening(false);
      }
    }
  };
  const searchEpisode = () => {
    const season = episodeNumber(seasonInput, true);
    const selected = episodeNumber(episodeInput);
    if (season == null || selected == null) {
      setNotice("Enter a valid season and episode number.");
      return;
    }
    clearEpisode();
    setEpisodeRequest({ season, episode: selected });
  };
  const selectedTitle = episode ? `${title?.title ?? ""} · ${episode.title} (S${String(episode.season)} E${String(episode.episode)})` : title?.title;
  const busy = creating || opening;
  const startManual = <>
    {phase && <p role="status" className="pc-help" data-testid="manual-connection-status">{localConnectionMessage[phase]}</p>}
    <div className="provider-chooser-actions">
      <CinemaButton size="settings" disabled={busy}
        onClick={() => { void (pending ? openSite({ kind: "return", ticket: pending.ticket }) : onCreateParty({ source: "manualWebsite" })); }}>
        {pending ? "Continue to manual room" : "Start manual website room"}</CinemaButton>
      {pending && <CinemaButton size="settings" variant="ghost" disabled={busy}
        onClick={() => { void openSite({ kind: "cancel", ticket: pending.ticket }); }}>Cancel website step</CinemaButton>}
    </div></>;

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
                setTitle(item); clearEpisode();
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
            <CinemaButton size="settings" variant="ghost" disabled={busy} onClick={() => {
              setTitle(null); setResults(null); clearEpisode();
            }}>Change title</CinemaButton>
          </div>
          {title.kind === "tv" && (
            <form className="provider-chooser-find" onSubmit={(event) => { event.preventDefault(); searchEpisode(); }}>
              <label className="pc-label">Season
                <input className="mp-form-field" type="number" min="0" max="9999" required
                  value={seasonInput} onChange={(event) => { setSeasonInput(event.target.value); clearEpisode(); }} />
              </label>
              <label className="pc-label">Episode
                <input className="mp-form-field" type="number" min="1" max="9999" required
                  value={episodeInput} onChange={(event) => { setEpisodeInput(event.target.value); clearEpisode(); }} />
              </label>
              <CinemaButton type="submit" size="settings" variant="neutral" disabled={busy}>Find episode</CinemaButton>
              {episodeRequest && <CinemaButton size="settings" variant="ghost" onClick={clearEpisode}>Show series instead</CinemaButton>}
              {episodeRequest && <p role="status">{episode
                ? `${episodeLookup?.status === "stale" ? "Saved episode: " : "Selected: "}${selectedTitle ?? episode.title}. Availability covers the season, not this episode.`
                : episodeLookup ? notice[episodeLookup.status] : "Checking that episode…"}</p>}
            </form>
          )}
          <label className="pc-label" htmlFor="stream-region">Your viewing region</label>
          <select id="stream-region" className="mp-form-field" value={region} disabled={busy}
            onChange={(event) => {
              setRegion(event.target.value); rememberWatchRegion(event.target.value);
              clearChoice();
            }}>
            <option value="">Choose a region</option>
            {regions.map(({ id, name }) => <option key={id} value={id}>{name}</option>)}
          </select>
          <p role="status" className="pc-help">{region
            ? !source ? "Confirm or change the episode before checking offers."
              : availability
                ? notice[availability.status] || (offers.length
                  ? `${title.kind === "tv" && !episode ? "Series offers may vary by episode. " : ""}Confirm title and access on the service.`
                  : "No listed offers for this region.")
                : "Checking availability…"
            : "Choose your region."}</p>
          {availability && "data" in availability && availability.data.listing && (
            <a href={availability.data.listing} target="_blank" rel="noreferrer">Regional listing on TMDB</a>
          )}
          <ul className="streaming-options" aria-label="Where to watch">
            {offers.map((entry) => {
              const supported = capabilities.find((item) => item.id === entry.adapter);
              return <li key={offerKey(entry)}>
                {supported ? <button type="button" className="streaming-choice" aria-pressed={selectedOffer === offerKey(entry)}
                  disabled={busy} onClick={() => {
                    setNotice(""); setSelectedOffer(offerKey(entry));
                  }}>{entry.name}<small>{offerLabels[entry.kind]} · {supported.playbackMethod === "EXTERNAL_ONLY" || !["free", "ads"].includes(entry.kind) ? "Browser only" : "Public embed must be checked separately"}</small></button>
                  : <span className="streaming-choice">{entry.name}<small>{offerLabels[entry.kind]} · No Movie Party integration</small></span>}
              </li>;
            })}
          </ul>
        </>
      )}
      {((currentLookup && !("data" in currentLookup)) || (episodeLookup && !("data" in episodeLookup))) &&
        <CinemaButton size="settings" variant="neutral" onClick={() => {
          setResults(null); setAvailable(null); clearChoice(); setRetry((n) => n + 1);
        }}>Retry lookup</CinemaButton>}
      {resume && (
        <section aria-label="Saved streaming title" className="provider-chooser-find">
          <h3>{resume.title}</h3>
          <p className="pc-help">{resume.providerId === "youtube"
            ? "Check the exact saved public video in Cinema. The old position is not restored automatically."
            : "Open the exact saved title on its official service. Its playback and saved position remain separate from Movie Party."}</p>
          <p role="status" className="pc-help">{saved.hint}</p>
          {resume.providerId === "youtube" ? (
            <CinemaButton size="settings" disabled={busy || !saved.decision?.actions.includes("prepareYoutube")}
              onClick={() => { void onCreateParty({ source: "youtube", url: resume.url }); }}>Check saved video in Cinema</CinemaButton>
          ) : (
            <>
              <CinemaButton size="settings" variant="neutral" disabled={busy || !saved.decision?.actions.includes("openExternal")}
                onClick={() => { void openSite({ kind: "saved", session: resume.sessionId }); }}>Open saved title on its service</CinemaButton>
              {startManual}
            </>
          )}
        </section>
      )}
      {service && externalOffer && (
        <section aria-label="External streaming" className="provider-chooser-find">
          <h3>{service.displayName}{offer ? ` · ${offerLabels[offer.kind]}` : ""}</h3>
          <p className="pc-help">Find {selectedTitle ?? "the exact title"} and watch in your browser, not in Cinema. Each viewer checks access, episode and edition.</p>
          <CinemaButton size="settings" variant="neutral" disabled={busy}
            onClick={() => { void openSite({ kind: "discovery", provider: service.id }); }}>Open service home page</CinemaButton>
          <VideoLinkForm key={offer?.id} intent="officialExternal" action="openExternal" context={service.id} busy={busy} label="Official title link" button="Open title in browser"
            onEdit={() => { live.current = {}; clearReceipt(true); setConnection(null); }}
            onLink={(url) => { void openSite({ kind: "discovery", provider: service.id, title: url }); }} />
          {startManual}
        </section>
      )}
      {!resume && (
        <section aria-label="Public YouTube video" className="provider-chooser-find">
          <h3>Play a public YouTube video in Cinema</h3>
          <p className="pc-help">Paste the exact link, independent of the catalogue. Only eligible public embeds play.</p>
          <CinemaButton size="settings" disabled={busy} onClick={onPasteLink}>Paste a YouTube link</CinemaButton>
        </section>
      )}
      {noticeText && <p role="alert">{noticeText}</p>}
      {!resume && <StreamingCredits />}
    </section>
  );
}

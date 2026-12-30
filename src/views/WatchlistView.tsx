import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import {
  ArrowLeft,
  ArrowUp,
  ArrowDown,
  Check,
  FolderOpen,
  Loader2,
  Plus,
  Search,
  Trash2,
  Tv,
} from "lucide-react";
import {
  addWatchlistEntry,
  listWatchlist,
  moveWatchlistEntry,
  moveWatchlistProposedEntry,
  pickWatchlistFile,
  resolveWatchlistFile,
  removeWatchlistEntry,
  setWatchlistWatched,
  type WatchlistEntry,
  type VisibleWatchlistMove,
} from "../backend/appRuntime";
import { searchTmdbMovies, type TmdbSuggestion } from "../home/tmdbSearch";

type WatchlistViewProps = {
  onBack: () => void;
  /** M9B scheduling: propose this entry for a future movie night. */
  onSchedule?: (entry: WatchlistEntry, localFile:string|null) => void;
  /** Existing authoritative AppSnapshot change stamp, not a poll counter. */
  liveRevision?: number;
  syncNotice?: string | null;
};

type LoadState =
  | { kind: "loading" }
  | { kind: "ready"; entries: WatchlistEntry[]; epoch: number }
  | { kind: "error"; message: string };

type ProposalDraft = {
  title: string;
  year: number | null;
  tmdbId: number | null;
  posterPath: string | null;
  fileName: string | null;
  fileChoice: string | null;
  attachmentFor: string | null;
};

const EMPTY_DRAFT: ProposalDraft = {
  title: "",
  year: null,
  tmdbId: null,
  posterPath: null,
  fileName: null,
  fileChoice: null,
  attachmentFor: null,
};

/** Plain-language copy for the backend's MP-WATCH codes. */
export function watchlistErrorCopy(code: string): string {
  if (code.includes("MP-WATCH-001")) return "Give the movie a title first.";
  if (code.includes("MP-WATCH-002")) return "That title is too long — keep it under 200 characters.";
  if (code.includes("MP-WATCH-006")) return "The 200 active movies are full. Remove one first.";
  if (code.includes("MP-WATCH-011")) return "Local file missing or changed. Choose it again.";
  if (code.includes("MP-WATCH-009")) return "Saved list and deletion history full. No changes saved.";
  if (code.includes("MP-WATCH-008")) return "That movie is no longer on the list — it may have been removed on another device.";
  if (code.includes("MP-WATCH-012")) return "The watchlist order changed. Try the move again.";
  if (code.includes("MP-STORE-001")) return "The watchlist could not be saved. Check that the app can write to its data folder.";
  return "That change did not go through. Try again.";
}

/** Split the list into the two sections the screen shows. */
export function splitWatchlist(entries: WatchlistEntry[]): {
  proposed: WatchlistEntry[];
  watched: WatchlistEntry[];
} {
  return {
    proposed: entries.filter((entry) => !entry.watched),
    watched: entries.filter((entry) => entry.watched),
  };
}

/** The native command checks the exact same two active, unwatched rows. */
export function visibleMoveScope(rows: WatchlistEntry[], index: number, delta: -1 | 1): VisibleWatchlistMove | null {
  const entry = rows[index], neighbor = rows[index + delta];
  return entry && neighbor && !entry.watched && !neighbor.watched && !entry.deleted && !neighbor.deleted
    ? { entry, neighbor, delta } : null;
}

/** A delayed local-file lookup may open only the same active, unwatched movie. */
export function watchlistSelectionCurrent(load: LoadState, epoch: number, selected: WatchlistEntry): boolean {
  const row = load.kind === "ready" && load.epoch === epoch
    ? load.entries.slice(0, ACTIVE_LIMIT).find((entry) => entry.entryId === selected.entryId)
    : undefined;
  return !!row && !row.watched && !row.deleted
    && Object.keys(row).length === Object.keys(selected).length
    && (Object.keys(selected) as (keyof WatchlistEntry)[]).every((key) => row[key] === selected[key]);
}

function sourceLabel(entry: WatchlistEntry): string {
  return entry.sourceKind === "localFile" ? "Local file" : "Watch online";
}

const association = (d: ProposalDraft) => JSON.stringify([d.title.trim().toLowerCase(), d.year, d.tmdbId]);
const ACTIVE_LIMIT = 200;

export function WatchlistView({ onBack, onSchedule, liveRevision, syncNotice }: WatchlistViewProps) {
  const [load, setLoad] = useState<LoadState>({ kind: "loading" });
  const [draft, setDraft] = useState<ProposalDraft>(EMPTY_DRAFT);
  const [suggestions, setSuggestions] = useState<TmdbSuggestion[]>([]);
  const [searchState, setSearchState] = useState<"idle" | "searching" | "done" | "offline">("idle");
  const [busy, setBusy] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const searchTimer = useRef<number | null>(null);
  const searchAbort = useRef<AbortController | null>(null);
  const readEpoch = useRef(0);
  const scheduleEpoch=useRef(0);
  const [overflowPage,setOverflowPage]=useState(0);
  const draftEpoch = useRef(0);
  const alive = useRef(false);
  const mutating = useRef(false);

  const retireSearch = useCallback(() => {
    draftEpoch.current++;
    if (searchTimer.current != null) window.clearTimeout(searchTimer.current);
    searchTimer.current = null;
    searchAbort.current?.abort();
    searchAbort.current = null;
  }, []);

  const invalidateSearch = () => {
    retireSearch(); setSuggestions([]); setSearchState("idle");
  };
  const refresh = useCallback(async () => {
    const epoch = ++readEpoch.current;
    const current = () => alive.current && readEpoch.current === epoch;
    try {
      const entries = await listWatchlist();
      if (current()) setLoad({ kind: "ready", entries, epoch });
    } catch {
      if (current()) setLoad({ kind: "error", message: "The watchlist could not be loaded. Check data folder access." });
    }
  }, []);

  const retireView=useCallback(()=>{
    alive.current=false;readEpoch.current++;scheduleEpoch.current++;retireSearch();
  },[retireSearch]);
  useEffect(() => {
    alive.current = true;
    return retireView;
  }, [retireView]);
  useEffect(() => { void refresh(); }, [refresh, liveRevision]);

  const sections = useMemo(
    () => (load.kind === "ready" ? splitWatchlist(load.entries.slice(0, ACTIVE_LIMIT)) : { proposed: [], watched: [] }),
    [load],
  );
  const entries = load.kind === "ready" ? load.entries : [];
  const overflow=entries.slice(ACTIVE_LIMIT);
  const page=Math.min(overflowPage,Math.max(0,Math.ceil(overflow.length/20)-1));
  const currentLoad=useRef(load);currentLoad.current=load;
  const associationPending = draft.fileName !== null && draft.attachmentFor !== association(draft);

  const runMutation = useCallback(async (action: () => Promise<WatchlistEntry[]>) => {
    if (mutating.current) return;
    mutating.current = true;
    const epoch = ++readEpoch.current;
    setBusy(true); setFormError(null);
    try {
      const next = await action();
      if (!alive.current) return;
      if (readEpoch.current === epoch) setLoad({ kind: "ready", entries: next, epoch });
      else await refresh();
    } catch (error) {
      const code = error instanceof Error ? error.message : String(error);
      if (alive.current) {
        setFormError(watchlistErrorCopy(code));
        if (code.includes("MP-WATCH-012")) await refresh();
      }
    } finally {
      mutating.current = false;
      if (alive.current) setBusy(false);
    }
  }, [refresh]);

  const onTitleChange = (value: string) => {
    invalidateSearch();
    setDraft(old => ({ ...old, title: value, year: null, tmdbId: null, posterPath: null }));
    setNotice(null);
    if (value.trim().length < 2) return;
    const epoch = draftEpoch.current;
    searchTimer.current = window.setTimeout(() => {
      const controller = new AbortController();
      searchAbort.current = controller;
      setSearchState("searching");
      void searchTmdbMovies(value, { signal: controller.signal }).then((outcome) => {
        if (!alive.current || epoch !== draftEpoch.current || controller.signal.aborted) return;
        if (outcome.kind === "ok") {
          setSuggestions(outcome.suggestions.slice(0, 6)); setSearchState("done");
        } else {
          setSuggestions([]); setSearchState(outcome.kind === "no-token" ? "idle" : "offline");
        }
      });
    }, 350);
  };

  const pickSuggestion = (suggestion: TmdbSuggestion) => {
    invalidateSearch();
    setDraft(old => ({ ...old, title: suggestion.title, year: suggestion.year, tmdbId: suggestion.tmdbId, posterPath: suggestion.posterPath }));
  };

  const attachLocalFile = async () => {
    invalidateSearch();
    const epoch = draftEpoch.current;
    try {
      const picked = await pickWatchlistFile();
      if (!alive.current || epoch !== draftEpoch.current || picked == null) return;
      const base = picked.basename;
      // The basename is all a friend needs; the native opaque choice binds
      // the actual local file without sending a path to any peer.
      setDraft(old => {
        const next = { ...old, fileName: base, fileChoice:picked.choiceId, title: old.title.trim() || base.replace(/\.[^.]+$/, "") };
        return { ...next, attachmentFor: association(next) };
      });
    } catch {
      if (alive.current && epoch === draftEpoch.current) setFormError("The file could not be selected.");
    }
  };

  const propose = async () => {
    if (mutating.current || associationPending) return;
    const title = draft.title.trim();
    if (!title) { setFormError(watchlistErrorCopy("MP-WATCH-001")); return; }
    invalidateSearch();
    const epoch = draftEpoch.current;
    await runMutation(async () => {
      const next = await addWatchlistEntry({
        title,
        year: draft.year,
        tmdbId: draft.tmdbId,
        posterPath: draft.posterPath,
        sourceKind: draft.fileName != null ? "localFile" : "online",
        mediaId: draft.fileName,
      }, draft.fileChoice??undefined);
      if (alive.current && epoch === draftEpoch.current) {
        setDraft(EMPTY_DRAFT); setNotice("Saved on this device. Syncs with friends when connected.");
      }
      return next;
    });
  };

  const renderRow = (entry: WatchlistEntry, index: number, total: number, saved = false) => {
    const {entryId:id,title,year,posterPath,watched}=entry;
    const move=(delta:number)=>runMutation(()=>moveWatchlistEntry(id,delta));
    const moveProposed = (delta: -1 | 1) => {
      const scope = visibleMoveScope(sections.proposed, index, delta);
      if (scope && scope.entry.entryId === id) void runMutation(() => moveWatchlistProposedEntry(scope));
    };
    const iconButton=(Icon:typeof ArrowUp,label:string,action:()=>void,disabled=false,name?:string,pressed?:boolean,danger=false)=>
      <button type="button" className={danger?"qi-icon-btn qi-btn--danger":"qi-icon-btn"} aria-label={label}
        aria-pressed={pressed} disabled={busy||disabled} data-testid={name?`watchlist-${name}-${id}`:undefined} onClick={action}>
        <Icon className="w-4 h-4" strokeWidth={name==="watched"?1.8:1.6}/>
      </button>;
    return (
      <li key={id} className="wl-row" data-testid={`watchlist-row-${id}`}>
        <div className="wl-poster" aria-hidden="true">
          {posterPath ? <img src={posterPath} alt="" loading="lazy" /> : <span>{title.trim().charAt(0).toUpperCase() || "?"}</span>}
        </div>
        <div className="wl-body">
          <p className="wl-title">{title}{year != null && <span className="wl-year"> {year}</span>}</p>
          <p className="wl-meta">{sourceLabel(entry)} · proposed by {entry.addedByName}</p>
        </div>
        <div className="wl-actions">
          {saved ? (
            <button type="button" className="qi-btn" disabled={busy} onClick={() => void move(-(ACTIVE_LIMIT+index))}>Move to active list</button>
          ) : !watched && <>
            {iconButton(ArrowUp,`Move ${title} up`,()=>{moveProposed(-1);},index===0)}
            {iconButton(ArrowDown,`Move ${title} down`,()=>{moveProposed(1);},index===total-1)}
          </>}
          {iconButton(Check,watched?`Put ${title} back on the list`:`Mark ${title} watched`,()=>void runMutation(()=>setWatchlistWatched(id,!watched)),false,"watched",watched)}
          {!saved && !watched && onSchedule && <button type="button" className="qi-btn" disabled={busy} onClick={()=>{
            const epoch=++scheduleEpoch.current;
            const current=()=>!mutating.current&&watchlistSelectionCurrent(currentLoad.current,readEpoch.current,entry);
            const retry=()=>{setFormError("The watchlist changed. Choose the movie again.");};
            if(!current()){retry();return;}
            setFormError(null);
            const open=(path:string|null)=>{
              if(!alive.current||scheduleEpoch.current!==epoch)return;
              if(current())onSchedule(entry,path);else retry();
            };
            void resolveWatchlistFile(id).then(open,()=>{open(null);});
          }}>Movie night</button>}
          {iconButton(Trash2,`Remove ${title} from the list`,()=>void runMutation(()=>removeWatchlistEntry(id)),false,"remove",undefined,true)}

        </div>
      </li>
    );
  };

  return (
    <div className="qi-screen wl-screen">
      <div className="qi-shell">
        <header className="qi-topbar">
          <div className="qi-topbar__left">
            <button type="button" onClick={() => {scheduleEpoch.current++;invalidateSearch();onBack();}} className="qi-back" data-testid="watchlist-back-btn">
              <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Back
            </button>
          </div>
          <span className="qi-net" data-tone="ready">
            <span className="qi-net__dot" aria-hidden="true" />
            {load.kind==="loading"?"Loading":load.kind==="error"?"Unavailable":entries.length===0?"Empty":`${String(entries.length)} movie${entries.length===1?"":"s"}`}
          </span>
        </header>

        <section className="watchlist-intro" aria-labelledby="watchlist-title">
          <h1 id="watchlist-title" className="qi-title">Watchlist</h1>
          <p className="qi-lead">Save movies for your next party. The list stays on this device and syncs with friends in a party.</p>
        </section>

        <section className="qi-card" aria-labelledby="wl-add-heading">
          <div className="qi-card__head">
            <h2 id="wl-add-heading">Propose a movie</h2>
          </div>
          <div className="wl-form">
            <label className="wl-field">
              <span className="wl-label">Movie title</span>
              <span className="wl-search">
                <Search className="w-4 h-4" strokeWidth={1.6} aria-hidden="true" />
                <input
                  type="text"
                  value={draft.title}
                  onChange={(event) => {
                    onTitleChange(event.target.value);
                  }}
                  placeholder="Search or type a title"
                  data-testid="watchlist-title-input"
                  autoComplete="off"
                />
                {searchState === "searching" ? (
                  <Loader2 className="w-4 h-4 animate-spin" aria-hidden="true" />
                ) : null}
              </span>
            </label>
            {suggestions.length > 0 ? (
              <>
                <ul className="wl-suggestions" role="listbox" aria-label="Matching movies">
                  {suggestions.map((suggestion) => (
                    <li key={suggestion.tmdbId}>
                      <button
                        type="button"
                        className="wl-suggestion"
                        onClick={() => {
                          pickSuggestion(suggestion);
                        }}
                      >
                        <span>{suggestion.title}</span>
                        {suggestion.year != null ? <span className="wl-year"> {suggestion.year}</span> : null}
                      </button>
                    </li>
                  ))}
                </ul>
                {/* MP-066: TMDB requires this sentence wherever its data shows. */}
                <p className="tmdb-attribution" data-testid="watchlist-tmdb-attribution">
                  This product uses the TMDB API but is not endorsed or certified by{" "}
                  <a href="https://www.themoviedb.org/" target="_blank" rel="noreferrer noopener">
                    TMDB
                  </a>
                  .
                </p>
              </>
            ) : null}
            {searchState === "offline" ? (
              <p className="wl-hint">
                Movie search is unavailable right now — type the title manually.
              </p>
            ) : null}
            <div className="wl-form-actions">
              <button type="button" className="qi-btn" onClick={() => void attachLocalFile()}>
                <FolderOpen className="w-4 h-4" strokeWidth={1.6} /> I have the file
              </button>
              {draft.fileName != null ? (
                <span className="wl-chip" data-tone="ready">
                  <Tv className="w-3.5 h-3.5" strokeWidth={1.6} /> {draft.fileName}
                </span>
              ) : (
                <span className="wl-hint">No local file attached.</span>
              )}
              {associationPending && <span role="status" className="wl-hint">Title changed. Keep this file?</span>}
              {associationPending && <button type="button" className="qi-btn" onClick={() => {invalidateSearch();setDraft(old=>({...old,attachmentFor:association(old)}));}}>Keep file</button>}
              {draft.fileName !== null && <button type="button" className="qi-btn" onClick={() => {invalidateSearch();setDraft(old=>({...old,fileName:null,fileChoice:null,attachmentFor:null}));}}>Remove file</button>}
              <button
                type="button"
                className="qi-btn qi-btn--accent"
                onClick={() => void propose()}
                disabled={busy || associationPending || draft.title.trim().length === 0}
                data-testid="watchlist-add-btn"
              >
                <Plus className="w-4 h-4" strokeWidth={1.8} /> Propose
              </button>
            </div>
          </div>
        </section>

        {formError != null ? (
          <p className="qi-note" role="alert" data-tone="danger" data-testid="watchlist-error">
            {formError}
          </p>
        ) : null}
        {syncNotice && <p className="qi-note" role="status">{syncNotice}</p>}
        {notice != null ? (
          <p className="qi-note" role="status" data-tone="ready">
            {notice}
          </p>
        ) : null}

        {load.kind === "loading" ? (
          <p className="wl-hint" role="status">
            Loading the list…
          </p>
        ) : load.kind === "error" ? (
          <p className="qi-note" role="alert" data-tone="danger">
            {load.message}
          </p>
        ) : (
          <>
            {([{kind:"proposed",title:"To watch",rows:sections.proposed},{kind:"watched",title:"Watched",rows:sections.watched}]).map(({kind,title,rows})=>
              (kind==="proposed"||rows.length>0)&&<section key={kind} aria-labelledby={`wl-${kind}-heading`}>
                <h2 id={`wl-${kind}-heading`} className="wl-section-title">{title}</h2>
                {rows.length===0?<p className="wl-hint" data-testid="watchlist-empty">Nothing proposed yet. Add the first movie above.</p>:
                  <ul className={kind==="watched"?"wl-list wl-list--watched":"wl-list"} data-testid={kind==="watched"?"watchlist-watched-list":"watchlist-list"}>
                    {rows.map((entry,index)=>renderRow(entry,index,rows.length))}
                  </ul>}
              </section>
            )}
            {overflow.length > 0 && <section aria-labelledby="wl-saved-heading">
              <h2 id="wl-saved-heading" className="wl-section-title">Saved beyond the active 200 · {overflow.length}</h2>
              <p className="wl-hint">These movies are kept and synced, not discarded.</p>
              <ul className="wl-list">{overflow.slice(page*20,page*20+20).map((entry,index)=>renderRow(entry,page*20+index,overflow.length,true))}</ul>
              {overflow.length>20 && <div className="wl-form-actions">
                <button type="button" className="qi-btn" disabled={page===0} onClick={()=>{setOverflowPage(page-1);}}>Previous</button>
                <span className="wl-hint">Page {page+1} of {Math.ceil(overflow.length/20)}</span>
                <button type="button" className="qi-btn" disabled={(page+1)*20>=overflow.length} onClick={()=>{setOverflowPage(page+1);}}>Next</button>
              </div>}
            </section>}
          </>
        )}
      </div>
    </div>
  );
}

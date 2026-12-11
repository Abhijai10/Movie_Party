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
  pickMediaFile,
  removeWatchlistEntry,
  setWatchlistWatched,
  type WatchlistEntry,
} from "../backend/appRuntime";
import { searchTmdbMovies, type TmdbSuggestion } from "../home/tmdbSearch";

type WatchlistViewProps = {
  onBack: () => void;
  /** M9B scheduling: propose this entry for a future movie night. */
  onSchedule?: (entry: WatchlistEntry) => void;
};

type LoadState =
  | { kind: "loading" }
  | { kind: "ready"; entries: WatchlistEntry[] }
  | { kind: "error"; message: string };

type ProposalDraft = {
  title: string;
  year: number | null;
  tmdbId: number | null;
  posterPath: string | null;
  fileName: string | null;
};

const EMPTY_DRAFT: ProposalDraft = {
  title: "",
  year: null,
  tmdbId: null,
  posterPath: null,
  fileName: null,
};

/** Plain-language copy for the backend's MP-WATCH codes. */
export function watchlistErrorCopy(code: string): string {
  if (code.includes("MP-WATCH-001")) return "Give the movie a title first.";
  if (code.includes("MP-WATCH-002")) return "That title is too long — keep it under 200 characters.";
  if (code.includes("MP-WATCH-006")) return "The list is full. Mark a movie watched or remove one first.";
  if (code.includes("MP-WATCH-008")) return "That movie is no longer on the list — it may have been removed on another device.";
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

function sourceLabel(entry: WatchlistEntry): string {
  return entry.sourceKind === "localFile" ? "Local file" : "Watch online";
}

export function WatchlistView({ onBack, onSchedule }: WatchlistViewProps) {
  const [load, setLoad] = useState<LoadState>({ kind: "loading" });
  const [draft, setDraft] = useState<ProposalDraft>(EMPTY_DRAFT);
  const [suggestions, setSuggestions] = useState<TmdbSuggestion[]>([]);
  const [searchState, setSearchState] = useState<"idle" | "searching" | "done" | "offline">("idle");
  const [busy, setBusy] = useState(false);
  const [formError, setFormError] = useState<string | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  const searchTimer = useRef<number | null>(null);

  const refresh = useCallback(async () => {
    try {
      const entries = await listWatchlist();
      setLoad({ kind: "ready", entries });
    } catch {
      setLoad({ kind: "error", message: "The watchlist could not be loaded. Check that the app can read its data folder." });
    }
  }, []);

  useEffect(() => {
    void refresh();
    return () => {
      if (searchTimer.current != null) window.clearTimeout(searchTimer.current);
    };
  }, [refresh]);

  const sections = useMemo(
    () => (load.kind === "ready" ? splitWatchlist(load.entries) : { proposed: [], watched: [] }),
    [load],
  );

  const entries = load.kind === "ready" ? load.entries : [];

  const runMutation = useCallback(
    async (action: () => Promise<WatchlistEntry[]>) => {
      setBusy(true);
      setFormError(null);
      try {
        const next = await action();
        setLoad({ kind: "ready", entries: next });
      } catch (error) {
        const message = error instanceof Error ? error.message : String(error);
        setFormError(watchlistErrorCopy(message));
      } finally {
        setBusy(false);
      }
    },
    [],
  );

  const onTitleChange = (value: string) => {
    setDraft({ ...draft, title: value, tmdbId: null, posterPath: null });
    setNotice(null);
    if (searchTimer.current != null) window.clearTimeout(searchTimer.current);
    if (value.trim().length < 2) {
      setSuggestions([]);
      setSearchState("idle");
      return;
    }
    searchTimer.current = window.setTimeout(() => {
      setSearchState("searching");
      void searchTmdbMovies(value).then((outcome) => {
        if (outcome.kind === "ok") {
          setSuggestions(outcome.suggestions.slice(0, 6));
          setSearchState("done");
        } else {
          setSuggestions([]);
          setSearchState(outcome.kind === "no-token" ? "idle" : "offline");
        }
      });
    }, 350);
  };

  const pickSuggestion = (suggestion: TmdbSuggestion) => {
    setDraft({
      ...draft,
      title: suggestion.title,
      year: suggestion.year,
      tmdbId: suggestion.tmdbId,
      posterPath: suggestion.posterPath,
    });
    setSuggestions([]);
    setSearchState("idle");
  };

  const attachLocalFile = async () => {
    const path = await pickMediaFile();
    if (path == null) return;
    const base = path.split(/[/\\]/).pop() ?? path;
    setDraft({
      ...draft,
      // The basename is all a friend needs to recognise the movie; the full
      // path never leaves this device.
      fileName: base,
      title: draft.title.trim().length > 0 ? draft.title : base.replace(/\.[^.]+$/, ""),
      tmdbId: null,
      posterPath: null,
    });
  };

  const propose = async () => {
    const title = draft.title.trim();
    if (title.length === 0) {
      setFormError(watchlistErrorCopy("MP-WATCH-001"));
      return;
    }
    await runMutation(async () => {
      const next = await addWatchlistEntry({
        title,
        year: draft.year,
        tmdbId: draft.tmdbId,
        posterPath: draft.posterPath,
        sourceKind: draft.fileName != null ? "localFile" : "online",
        mediaId: draft.fileName,
      });
      setDraft(EMPTY_DRAFT);
      setSuggestions([]);
      setNotice(`"${title}" is on the list.`);
      return next;
    });
  };

  const renderRow = (entry: WatchlistEntry, index: number, total: number) => {
    const initial = entry.title.trim().charAt(0).toUpperCase() || "?";
    return (
      <li key={entry.entryId} className="wl-row" data-testid={`watchlist-row-${entry.entryId}`}>
        <div className="wl-poster" aria-hidden="true">
          {entry.posterPath ? <img src={entry.posterPath} alt="" loading="lazy" /> : <span>{initial}</span>}
        </div>
        <div className="wl-body">
          <p className="wl-title">
            {entry.title}
            {entry.year != null ? <span className="wl-year"> {entry.year}</span> : null}
          </p>
          <p className="wl-meta">
            {sourceLabel(entry)} · proposed by {entry.addedByName}
          </p>
        </div>
        <div className="wl-actions">
          {!entry.watched ? (
            <>
              <button
                type="button"
                className="qi-icon-btn"
                aria-label={`Move ${entry.title} up`}
                disabled={busy || index === 0}
                onClick={() => {
                  void runMutation(() => moveWatchlistEntry(entry.entryId, -1));
                }}
              >
                <ArrowUp className="w-4 h-4" strokeWidth={1.6} />
              </button>
              <button
                type="button"
                className="qi-icon-btn"
                aria-label={`Move ${entry.title} down`}
                disabled={busy || index === total - 1}
                onClick={() => {
                  void runMutation(() => moveWatchlistEntry(entry.entryId, 1));
                }}
              >
                <ArrowDown className="w-4 h-4" strokeWidth={1.6} />
              </button>
            </>
          ) : null}
          <button
            type="button"
            className={entry.watched ? "qi-icon-btn" : "qi-icon-btn"}
            aria-label={entry.watched ? `Put ${entry.title} back on the list` : `Mark ${entry.title} watched`}
            aria-pressed={entry.watched}
            disabled={busy}
            data-testid={`watchlist-watched-${entry.entryId}`}
            onClick={() => {
              void runMutation(() => setWatchlistWatched(entry.entryId, !entry.watched));
            }}
          >
            <Check className="w-4 h-4" strokeWidth={1.8} />
          </button>
          {!entry.watched && onSchedule ? (
            <button
              type="button"
              className="qi-btn"
              onClick={() => {
                onSchedule(entry);
              }}
            >
              Movie night
            </button>
          ) : null}
          <button
            type="button"
            className="qi-icon-btn qi-btn--danger"
            aria-label={`Remove ${entry.title} from the list`}
            disabled={busy}
            data-testid={`watchlist-remove-${entry.entryId}`}
            onClick={() => {
              void runMutation(() => removeWatchlistEntry(entry.entryId));
            }}
          >
            <Trash2 className="w-4 h-4" strokeWidth={1.6} />
          </button>
        </div>
      </li>
    );
  };

  return (
    <div className="qi-screen wl-screen">
      <div className="qi-shell">
        <header className="qi-topbar">
          <div className="qi-topbar__left">
            <button type="button" onClick={onBack} className="qi-back" data-testid="watchlist-back-btn">
              <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Back
            </button>
            <span className="qi-brand">Watchlist</span>
          </div>
          <span className="qi-net" data-tone="ready">
            <span className="qi-net__dot" aria-hidden="true" />
            {entries.length === 0 ? "Empty" : `${String(entries.length)} movie${entries.length === 1 ? "" : "s"}`}
          </span>
        </header>

        <section className="qi-hero">
          <p className="qi-eyebrow">Shared with friends</p>
          <h1 className="qi-title">Movies you both want to watch</h1>
          <p className="qi-lead">
            Propose a movie here and everyone in your next party sees it. The list lives on each
            device and syncs while you are in a party together — there is no account or server
            holding it.
          </p>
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
                Movie search is unavailable right now — type the title and it will still be added.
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
                <span className="wl-hint">No file — it will play from a provider.</span>
              )}
              <button
                type="button"
                className="qi-btn qi-btn--accent"
                onClick={() => void propose()}
                disabled={busy || draft.title.trim().length === 0}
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
            <section aria-labelledby="wl-proposed-heading">
              <h2 id="wl-proposed-heading" className="wl-section-title">
                To watch
              </h2>
              {sections.proposed.length === 0 ? (
                <p className="wl-hint" data-testid="watchlist-empty">
                  Nothing proposed yet. Add the first movie above.
                </p>
              ) : (
                <ul className="wl-list" data-testid="watchlist-list">
                  {sections.proposed.map((entry, index) =>
                    renderRow(entry, index, sections.proposed.length),
                  )}
                </ul>
              )}
            </section>

            {sections.watched.length > 0 ? (
              <section aria-labelledby="wl-watched-heading">
                <h2 id="wl-watched-heading" className="wl-section-title">
                  Watched
                </h2>
                <ul className="wl-list wl-list--watched" data-testid="watchlist-watched-list">
                  {sections.watched.map((entry, index) =>
                    renderRow(entry, index, sections.watched.length),
                  )}
                </ul>
              </section>
            ) : null}
          </>
        )}
      </div>
    </div>
  );
}

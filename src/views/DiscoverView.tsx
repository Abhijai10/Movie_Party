import { useCallback, useEffect, useMemo, useState } from "react";
import {
  ArrowLeft,
  Check,
  ChevronRight,
  Film,
  History,
  ListVideo,
  Minus,
  Plus,
  ShieldCheck,
  ThumbsDown,
  ThumbsUp,
  Trash2,
} from "lucide-react";
import {
  addPlaylistEpisode,
  addRecommendation,
  BackendCommandError,
  advanceEpisode,
  clearWatchHistory,
  createEpisodePlaylist,
  deleteEpisodePlaylist,
  getSocialView,
  removePlaylistEpisode,
  removeRecommendation,
  searchSocial,
  setSocialSharePolicy,
  voteRecommendation,
  type EpisodePlaylist,
  type Recommendation,
  type SocialSearchHit,
  type SocialView,
} from "../backend/appRuntime";
import {
  formatMinutes,
  historySubtitle,
  myVote,
  nextVoteValue,
  parseReleaseYear,
  privacySummary,
  searchHitLine,
  statsLine,
  tallyVotes,
  transitionCopy,
  voteLabel,
} from "../social/discover";

type DiscoverTab = "recommendations" | "history" | "playlists";

type LoadState =
  | { kind: "loading" }
  | { kind: "ready"; view: SocialView }
  | { kind: "error"; message: string };

export type DiscoverViewProps = {
  onBack: () => void;
};

type SearchResults =
  | { kind: "loading" }
  | { kind: "ready"; hits: SocialSearchHit[] }
  | { kind: "error" };

export async function runDiscoverSearch(query: string): Promise<SearchResults> {
  try {
    return { kind: "ready", hits: await searchSocial(query) };
  } catch (error) {
    // The IPC wrapper logs the stable code; the user gets a separate failure state.
    const code = error instanceof BackendCommandError ? error.code : "unavailable";
    console.warn("Discover search did not complete:", code);
    return { kind: "error" };
  }
}

export function SearchStatus({ result, retry }: { result: SearchResults; retry: () => void }) {
  switch (result.kind) {
    case "loading": return <p className="qi-lead" role="status">Searching…</p>;
    case "error": return <div className="qi-note" role="alert">
      Could not search your lists. <button type="button" className="qi-btn" onClick={retry}>Try again</button>
    </div>;
    case "ready": return result.hits.length === 0
      ? <p className="qi-note">No matches. Your search stayed on this device.</p>
      : <ul className="ds-list">{result.hits.map((hit) => (
        <li key={`${hit.kind}-${hit.documentId}`} className="ds-row">
          <div className="ds-row__main">
            <p className="ds-row__title">{hit.title}</p>
            <p className="ds-row__meta">{searchHitLine(hit)}</p>
          </div>
        </li>
      ))}</ul>;
  }
}

const TABS: Array<{ id: DiscoverTab; label: string; icon: typeof Film }> = [
  { id: "recommendations", label: "Recommendations", icon: Film },
  { id: "history", label: "History", icon: History },
  { id: "playlists", label: "Playlists", icon: ListVideo },
];

export function DiscoverView({ onBack }: DiscoverViewProps) {
  const [state, setState] = useState<LoadState>({ kind: "loading" });
  const [tab, setTab] = useState<DiscoverTab>("recommendations");
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [problem, setProblem] = useState<string | null>(null);
  const [query, setQuery] = useState("");
  const [search, setSearch] = useState<{ query: string; attempt: number; result: SearchResults } | null>(null);
  const [searchAttempt, setSearchAttempt] = useState(0);
  const trimmedQuery = query.trim();
  const searchResult = search?.query === trimmedQuery && search.attempt === searchAttempt
    ? search.result : { kind: "loading" as const };

  const load = useCallback(async () => {
    try {
      setState({ kind: "ready", view: await getSocialView() });
    } catch (error) {
      setState({ kind: "error", message: describe(error) });
    }
  }, []);

  useEffect(() => {
    void load();
  }, [load]);

  // The query is answered by the local index, so the only delay is the debounce.
  useEffect(() => {
    if (trimmedQuery.length < 2) return;
    let cancelled = false;
    const timer = window.setTimeout(() => {
      void runDiscoverSearch(trimmedQuery).then((result) => {
        if (!cancelled) setSearch({ query: trimmedQuery, attempt: searchAttempt, result });
      });
    }, 180);
    return () => {
      cancelled = true;
      window.clearTimeout(timer);
    };
  }, [trimmedQuery, searchAttempt]);

  const run = useCallback((work: () => Promise<SocialView>, done?: string): void => {
    void (async () => {
      setBusy(true);
      setProblem(null);
      try {
        const view = await work();
        setState({ kind: "ready", view });
        // A successful local write refreshes the index, even for an unchanged query.
        setSearchAttempt((attempt) => attempt + 1);
        if (done) setNotice(done);
      } catch (error) {
        setProblem(describe(error));
      } finally {
        setBusy(false);
      }
    })();
  }, []);

  if (state.kind === "loading") {
    return (
      <section className="qi-screen" aria-busy="true">
        <div className="qi-shell ds-shell"><p className="qi-lead">Loading your shared lists…</p></div>
      </section>
    );
  }

  if (state.kind === "error") {
    return (
      <section className="qi-screen">
        <div className="qi-shell ds-shell"><h1 className="qi-title">Discover</h1>
        <p className="qi-note" role="alert">
          {state.message}
        </p>
        <button type="button" className="qi-btn qi-btn--accent" onClick={() => void load()}>
          Try again
        </button>
        <button type="button" className="qi-btn" onClick={onBack}>
          Back to Home
        </button></div>
      </section>
    );
  }

  const view = state.view;
  const deviceId = view.localStats?.deviceId ?? "";

  return (
    <section className="qi-screen ds-screen">
      <div className="qi-shell ds-shell">
      <header className="qi-topbar">
        <div className="qi-topbar__left">
          <button type="button" className="qi-back" onClick={onBack} aria-label="Back to Home">
            <ArrowLeft className="w-4 h-4" aria-hidden="true" />
          </button>
          <span className="qi-brand">Discover</span>
        </div>
        <span className="ds-privacy" title={privacySummary(view.sharePolicy)}>
          <ShieldCheck className="w-4 h-4" aria-hidden="true" />
          {view.sharePolicy.shareHistory || view.sharePolicy.shareStats ? "Sharing on" : "Private"}
        </span>
      </header>

      <nav className="ds-tabs" aria-label="Discover sections">
        {TABS.map((entry) => {
          const Icon = entry.icon;
          return (
            <button
              key={entry.id}
              type="button"
              className={entry.id === tab ? "ds-tab ds-tab--active" : "ds-tab"}
              aria-current={entry.id === tab ? "page" : undefined}
              onClick={() => { setTab(entry.id); }}
            >
              <Icon className="w-4 h-4" aria-hidden="true" />
              {entry.label}
            </button>
          );
        })}
      </nav>

      <div className="ds-search">
        <label className="ds-search__field">
          <span className="ds-search__label">Search your lists</span>
          <input
            type="search"
            className="ds-search__input"
            value={query}
            placeholder="Title, note or playlist"
            autoComplete="off"
            onChange={(event) => { setQuery(event.target.value); }}
          />
        </label>
      </div>
      {trimmedQuery.length >= 2 ? (
        <section className="ds-search__results" aria-label="Search results">
          <h2 className="ds-section">Results</h2>
          <SearchStatus result={searchResult} retry={() => { setSearchAttempt((n) => n + 1); }} />
        </section>
      ) : null}

      <div className="ds-body">
        {notice ? (
          <p className="ds-notice" role="status">
            <Check className="w-4 h-4" aria-hidden="true" />
            {notice}
          </p>
        ) : null}
        {problem ? (
          <p className="qi-note" role="alert">
            {problem}
          </p>
        ) : null}

        {tab === "recommendations" ? (
          <RecommendationsTab
            view={view}
            deviceId={deviceId}
            busy={busy}
            onVote={(id, value) => { run(() => voteRecommendation(id, value)); }}
            onRemove={(id) => { run(() => removeRecommendation(id), "Recommendation removed for everyone."); }
            }
            onPropose={(input) => { run(() => addRecommendation(input), "Recommendation shared with the room."); }
            }
          />
        ) : null}

        {tab === "history" ? (
          <HistoryTab
            view={view}
            busy={busy}
            onShare={(policy) => { run(() => setSocialSharePolicy(policy)); }}
            onClear={() => { run(
                () => clearWatchHistory(),
                "History deleted from this device, and sharing is off.",
              ); }
            }
          />
        ) : null}

        {tab === "playlists" ? (
          <PlaylistsTab
            view={view}
            busy={busy}
            onCreate={(title) => { run(() => createEpisodePlaylist(title, []), "Playlist created."); }
            }
            onAddEpisode={(playlistId, title, mediaId) => { run(() =>
                addPlaylistEpisode(playlistId, {
                  title,
                  sourceKind: "localFile",
                  mediaId,
                  durationMs: null,
                }),
              ); }
            }
            onRemoveEpisode={(playlistId, episodeId) => { run(() => removePlaylistEpisode(playlistId, episodeId)); }
            }
            onDelete={(playlistId) => { run(() => deleteEpisodePlaylist(playlistId)); }}
            onAdvance={(playlistId, currentEpisodeId) => {
              void (async () => {
                setBusy(true);
                setProblem(null);
                try {
                  const transition = await advanceEpisode(playlistId, currentEpisodeId);
                  setNotice(transitionCopy(transition));
                  await load();
                } catch (error) {
                  setProblem(describe(error));
                } finally {
                  setBusy(false);
                }
              })();
            }}
          />
        ) : null}
      </div>
      </div>
    </section>
  );
}

function describe(error: unknown): string {
  if (error instanceof Error) return error.message;
  return String(error);
}

function RecommendationsTab({
  view,
  deviceId,
  busy,
  onVote,
  onRemove,
  onPropose,
}: {
  view: SocialView;
  deviceId: string;
  busy: boolean;
  onVote: (id: string, value: number) => void;
  onRemove: (id: string) => void;
  onPropose: (input: {
    title: string;
    year: number | null;
    tmdbId: null;
    sourceKind: string;
    mediaId: null;
    note: string | null;
  }) => void;
}) {
  const [title, setTitle] = useState("");
  const [year, setYear] = useState("");
  const [note, setNote] = useState("");

  const trimmed = title.trim();
  const yearValue = useMemo(() => parseReleaseYear(year), [year]);

  return (
    <div className="ds-panel ds-panel--recommendations">
      <form
        className="ds-form"
        onSubmit={(event) => {
          event.preventDefault();
          if (!trimmed || busy) return;
          onPropose({
            title: trimmed,
            year: yearValue,
            tmdbId: null,
            sourceKind: "online",
            mediaId: null,
            note: note.trim() ? note.trim() : null,
          });
          setTitle("");
          setYear("");
          setNote("");
        }}
      >
        <h2 className="qi-card__head">Recommend a movie</h2>
        <label className="ds-field">
          <span className="ds-label">Title</span>
          <input
            className="ds-input"
            value={title}
            onChange={(event) => { setTitle(event.target.value); }}
            placeholder="Arrival"
            maxLength={200}
            required
          />
        </label>
        <div className="ds-row">
          <label className="ds-field ds-field--year">
            <span className="ds-label">Year (optional)</span>
            <input
              className="ds-input"
              inputMode="numeric"
              value={year}
              onChange={(event) => { setYear(event.target.value.replace(/[^0-9]/g, "").slice(0, 4)); }}
              placeholder="2016"
            />
          </label>
          <label className="ds-field">
            <span className="ds-label">Why this one (optional)</span>
            <input
              className="ds-input"
              value={note}
              onChange={(event) => { setNote(event.target.value); }}
              placeholder="The sound design"
              maxLength={280}
            />
          </label>
        </div>
        <button type="submit" className="qi-btn qi-btn--accent" disabled={!trimmed || busy}>
          <Plus className="w-4 h-4" aria-hidden="true" />
          Propose
        </button>
      </form>

      <ul className="ds-list" aria-label="Recommendations, best first">
        {view.recommendations.length === 0 ? (
          <li className="ds-empty">Nothing proposed yet. Add the first movie.</li>
        ) : null}
        {view.recommendations.map((entry) => (
          <RecommendationRow
            key={entry.recommendationId}
            entry={entry}
            deviceId={deviceId}
            busy={busy}
            onVote={onVote}
            onRemove={onRemove}
          />
        ))}
      </ul>
    </div>
  );
}

function RecommendationRow({
  entry,
  deviceId,
  busy,
  onVote,
  onRemove,
}: {
  entry: Recommendation;
  deviceId: string;
  busy: boolean;
  onVote: (id: string, value: number) => void;
  onRemove: (id: string) => void;
}) {
  const tally = tallyVotes(entry.votes);
  const mine = myVote(entry.votes, deviceId);
  const subtitle = [entry.year ? String(entry.year) : null, entry.addedByName]
    .filter(Boolean)
    .join(" · ");

  return (
    <li className="ds-item">
      <div className="ds-item__body">
        <p className="ds-item__title">
          {entry.title}
          {entry.note ? <span className="ds-item__note"> — {entry.note}</span> : null}
        </p>
        <p className="ds-meta">
          {subtitle}
          {subtitle ? " · " : ""}
          {voteLabel(tally)}
        </p>
      </div>
      <div className="ds-actions">
        <button
          type="button"
          className={mine === 1 ? "ds-vote ds-vote--on" : "ds-vote"}
          aria-pressed={mine === 1}
          aria-label={`Upvote ${entry.title}`}
          disabled={busy}
          onClick={() => { onVote(entry.recommendationId, nextVoteValue(mine, 1)); }}
        >
          <ThumbsUp className="w-4 h-4" aria-hidden="true" />
          <span className="ds-count">{tally.up}</span>
        </button>
        <button
          type="button"
          className={mine === -1 ? "ds-vote ds-vote--on" : "ds-vote"}
          aria-pressed={mine === -1}
          aria-label={`Downvote ${entry.title}`}
          disabled={busy}
          onClick={() => { onVote(entry.recommendationId, nextVoteValue(mine, -1)); }}
        >
          <ThumbsDown className="w-4 h-4" aria-hidden="true" />
          <span className="ds-count">{tally.down}</span>
        </button>
        {entry.addedByDeviceId === deviceId ? (
          <button
            type="button"
            className="ds-icon"
            aria-label={`Remove ${entry.title}`}
            disabled={busy}
            onClick={() => { onRemove(entry.recommendationId); }}
          >
            <Trash2 className="w-4 h-4" aria-hidden="true" />
          </button>
        ) : null}
      </div>
    </li>
  );
}

function HistoryTab({
  view,
  busy,
  onShare,
  onClear,
}: {
  view: SocialView;
  busy: boolean;
  onShare: (policy: SocialSharePolicyAlias) => void;
  onClear: () => void;
}) {
  const [confirming, setConfirming] = useState(false);

  return (
    <div className="ds-panel">
      <section className="qi-card" aria-labelledby="ds-privacy-heading">
        <h2 className="qi-card__head" id="ds-privacy-heading">
          What friends can see
        </h2>
        <p className="ds-meta">{privacySummary(view.sharePolicy)}</p>
        <label className="ds-switch">
          <input
            type="checkbox"
            checked={view.sharePolicy.shareHistory}
            disabled={busy}
            onChange={(event) => { onShare({ ...view.sharePolicy, shareHistory: event.target.checked }); }
            }
          />
          <span>Share my watch history with friends</span>
        </label>
        <label className="ds-switch">
          <input
            type="checkbox"
            checked={view.sharePolicy.shareStats}
            disabled={busy}
            onChange={(event) => { onShare({ ...view.sharePolicy, shareStats: event.target.checked }); }}
          />
          <span>Share my viewing statistics (counts only)</span>
        </label>
        <p className="ds-hint">
          History never includes a page address or a file path — only the title, the provider and how
          far you got.
        </p>
      </section>

      <section className="qi-card" aria-labelledby="ds-stats-heading">
        <h2 className="qi-card__head" id="ds-stats-heading">
          Watching together
        </h2>
        <p className="ds-stats">
          You: {statsLine(view.localStats)} · {view.localStats?.partiesJoined ?? 0} parties
        </p>
        <p className="ds-meta">
          Room total: {view.totals.participants} participants, {view.totals.titlesWatched} titles,{" "}
          {formatMinutes(view.totals.minutesWatched)}
        </p>
        {view.peerStats.length > 0 ? (
          <ul className="ds-peers" aria-label="Friends' viewing">
            {view.peerStats.map((peer) => (
              <li key={peer.deviceId}>
                {peer.displayName}: {statsLine(peer)}
              </li>
            ))}
          </ul>
        ) : (
          <p className="ds-hint">
            Friends&apos; numbers appear here only if they chose to share them.
          </p>
        )}
      </section>

      <section className="qi-card" aria-labelledby="ds-history-heading">
        <div className="ds-card-head">
          <h2 className="qi-card__head" id="ds-history-heading">
            Watch history
          </h2>
          {view.history.length > 0 ? (
            confirming ? (
              <div className="ds-actions">
                <button
                  type="button"
                  className="qi-btn qi-btn--danger"
                  disabled={busy}
                  onClick={() => {
                    setConfirming(false);
                    onClear();
                  }}
                >
                  Delete everything
                </button>
                <button type="button" className="qi-btn" onClick={() => { setConfirming(false); }}>
                  Keep it
                </button>
              </div>
            ) : (
              <button type="button" className="qi-btn" onClick={() => { setConfirming(true); }}>
                <Minus className="w-4 h-4" aria-hidden="true" />
                Clear history
              </button>
            )
          ) : null}
        </div>
        <ul className="ds-list" aria-label="Watch history, newest first">
          {view.history.length === 0 ? (
            <li className="ds-empty">No movies watched yet.</li>
          ) : null}
          {view.history.map((entry) => (
            <li className="ds-item" key={entry.historyId}>
              <div className="ds-item__body">
                <p className="ds-item__title">
                  {entry.title}
                  {entry.year ? <span className="ds-meta"> ({entry.year})</span> : null}
                </p>
                <p className="ds-meta">{historySubtitle(entry)}</p>
              </div>
            </li>
          ))}
        </ul>
      </section>
    </div>
  );
}

type SocialSharePolicyAlias = { shareHistory: boolean; shareStats: boolean };

function PlaylistsTab({
  view,
  busy,
  onCreate,
  onAddEpisode,
  onRemoveEpisode,
  onDelete,
  onAdvance,
}: {
  view: SocialView;
  busy: boolean;
  onCreate: (title: string) => void;
  onAddEpisode: (playlistId: string, title: string, mediaId: string | null) => void;
  onRemoveEpisode: (playlistId: string, episodeId: string) => void;
  onDelete: (playlistId: string) => void;
  onAdvance: (playlistId: string, currentEpisodeId: string | null) => void;
}) {
  const [title, setTitle] = useState("");

  return (
    <div className="ds-panel">
      <form
        className="ds-form"
        onSubmit={(event) => {
          event.preventDefault();
          const trimmed = title.trim();
          if (!trimmed || busy) return;
          onCreate(trimmed);
          setTitle("");
        }}
      >
        <h2 className="qi-card__head">New episodic playlist</h2>
        <label className="ds-field">
          <span className="ds-label">Playlist name</span>
          <input
            className="ds-input"
            value={title}
            onChange={(event) => { setTitle(event.target.value); }}
            placeholder="Season 1"
            maxLength={200}
            required
          />
        </label>
        <button type="submit" className="qi-btn qi-btn--accent" disabled={!title.trim() || busy}>
          <Plus className="w-4 h-4" aria-hidden="true" />
          Create
        </button>
      </form>

      {view.playlists.length === 0 ? (
        <p className="ds-empty">No playlists yet. Create one to queue a whole season.</p>
      ) : null}

      {view.playlists.map((playlist) => (
        <PlaylistCard
          key={playlist.playlistId}
          playlist={playlist}
          busy={busy}
          currentEpisodeId={
            view.currentEpisode?.playlistId === playlist.playlistId
              ? view.currentEpisode.episodeId
              : null
          }
          onAddEpisode={onAddEpisode}
          onRemoveEpisode={onRemoveEpisode}
          onDelete={onDelete}
          onAdvance={onAdvance}
        />
      ))}
    </div>
  );
}

function PlaylistCard({
  playlist,
  busy,
  currentEpisodeId,
  onAddEpisode,
  onRemoveEpisode,
  onDelete,
  onAdvance,
}: {
  playlist: EpisodePlaylist;
  busy: boolean;
  currentEpisodeId: string | null;
  onAddEpisode: (playlistId: string, title: string, mediaId: string | null) => void;
  onRemoveEpisode: (playlistId: string, episodeId: string) => void;
  onDelete: (playlistId: string) => void;
  onAdvance: (playlistId: string, currentEpisodeId: string | null) => void;
}) {
  const [episodeTitle, setEpisodeTitle] = useState("");
  const episodes = [...playlist.items]
    .filter((item) => !item.deleted)
    .sort((a, b) => a.ordinal - b.ordinal || a.episodeId.localeCompare(b.episodeId));

  return (
    <section className="qi-card" aria-labelledby={`pl-${playlist.playlistId}`}>
      <div className="ds-card-head">
        <h3 className="qi-card__head" id={`pl-${playlist.playlistId}`}>
          {playlist.title}
        </h3>
        <div className="ds-actions">
          <button
            type="button"
            className="qi-btn qi-btn--accent"
            disabled={busy || episodes.length === 0}
            onClick={() => { onAdvance(playlist.playlistId, currentEpisodeId); }}
          >
            <ChevronRight className="w-4 h-4" aria-hidden="true" />
            Next episode
          </button>
          <button
            type="button"
            className="ds-icon"
            aria-label={`Delete ${playlist.title}`}
            disabled={busy}
            onClick={() => { onDelete(playlist.playlistId); }}
          >
            <Trash2 className="w-4 h-4" aria-hidden="true" />
          </button>
        </div>
      </div>

      <ol className="ds-list" aria-label={`${playlist.title} episodes`}>
        {episodes.length === 0 ? <li className="ds-empty">No episodes yet.</li> : null}
        {episodes.map((item) => (
          <li
            className={item.episodeId === currentEpisodeId ? "ds-item ds-item--current" : "ds-item"}
            key={item.episodeId}
          >
            <div className="ds-item__body">
              <p className="ds-item__title">
                {item.ordinal}. {item.title}
                {item.episodeId === currentEpisodeId ? (
                  <span className="ds-chip">Playing now</span>
                ) : null}
              </p>
            </div>
            <button
              type="button"
              className="ds-icon"
              aria-label={`Remove episode ${item.title}`}
              disabled={busy}
              onClick={() => { onRemoveEpisode(playlist.playlistId, item.episodeId); }}
            >
              <Trash2 className="w-4 h-4" aria-hidden="true" />
            </button>
          </li>
        ))}
      </ol>

      <form
        className="ds-inline"
        onSubmit={(event) => {
          event.preventDefault();
          const trimmed = episodeTitle.trim();
          if (!trimmed || busy) return;
          onAddEpisode(playlist.playlistId, trimmed, null);
          setEpisodeTitle("");
        }}
      >
        <label className="ds-field">
          <span className="ds-label">Add an episode</span>
          <input
            className="ds-input"
            value={episodeTitle}
            onChange={(event) => { setEpisodeTitle(event.target.value); }}
            placeholder="Episode title"
            maxLength={200}
          />
        </label>
        <button type="submit" className="qi-btn" disabled={!episodeTitle.trim() || busy}>
          <Plus className="w-4 h-4" aria-hidden="true" />
          Add
        </button>
      </form>
    </section>
  );
}

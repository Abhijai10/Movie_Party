// Test-only IPC fixture. Never imported by the production entry point.
//
// Discover depends on two devices, a shared room and a watched party, so most
// of its states cannot be reached on one machine. This harness renders the real
// DiscoverView against fixed answers so the vote buttons, the privacy switches,
// the history list and an episodic playlist can be looked at at phone and
// desktop widths. It declares the viewport meta so a 390px render really is the
// phone layout.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC as installIpcHarness, mockWindows as installWindowHarness } from "@tauri-apps/api/mocks";
import type {
  EpisodePlaylist,
  Recommendation,
  SocialSearchHit,
  SocialView,
  WatchHistoryEntry,
} from "../backend/appRuntime";
import { DiscoverView } from "../views/DiscoverView";
import "../styles.css";

installWindowHarness("main");

/**
 * The fixture's stand-in for the Rust index.
 *
 * It applies the same rule the real one does — lowercase alphanumeric tokens,
 * title/note/provider, prefix match from three characters — because a fixture
 * that matches on `includes()` would let a broken index look fine here.
 */
function fixtureSearch(query: string, docs: SocialSearchHit[]): SocialSearchHit[] {
  const terms = query
    .toLowerCase()
    .split(/[^a-z0-9]+/)
    .filter((term) => term.length >= 2);
  if (terms.length === 0) return [];
  return docs
    .map((doc) => {
      const matches = terms.filter(
        (term) =>
          doc.title.toLowerCase().includes(term) ||
          doc.note.toLowerCase().includes(term) ||
          doc.provider.toLowerCase().includes(term),
      );
      return { doc, matches };
    })
    .filter((entry) => entry.matches.length > 0)
    .sort((a, b) => b.matches.length - a.matches.length || a.doc.title.localeCompare(b.doc.title))
    .map((entry) => ({ ...entry.doc, matchedTerms: entry.matches }));
}

const now = Date.now();
const me = "device-abhi";

const arrival: Recommendation = {
  recommendationId: "rec-arrival",
  title: "Arrival",
  year: 2016,
  tmdbId: null,
  sourceKind: "localFile",
  mediaId: null,
  note: "the sound design",
  addedByDeviceId: "device-priya",
  addedByName: "Priya",
  createdAtMs: now - 900_000,
  updatedAtMs: now - 60_000,
  updatedByDeviceId: "device-priya",
  deleted: false,
  votes: [
    { voterDeviceId: me, value: 1, updatedAtMs: now - 120_000, updatedByDeviceId: me },
    {
      voterDeviceId: "device-priya",
      value: 1,
      updatedAtMs: now - 60_000,
      updatedByDeviceId: "device-priya",
    },
  ],
};

const heat: Recommendation = {
  recommendationId: "rec-heat",
  title: "Heat",
  year: 1995,
  tmdbId: null,
  sourceKind: "online",
  mediaId: null,
  note: null,
  addedByDeviceId: me,
  addedByName: "Abhi",
  createdAtMs: now - 600_000,
  updatedAtMs: now - 300_000,
  updatedByDeviceId: me,
  deleted: false,
  votes: [
    {
      voterDeviceId: "device-priya",
      value: -1,
      updatedAtMs: now - 300_000,
      updatedByDeviceId: "device-priya",
    },
  ],
};

const historyRows: WatchHistoryEntry[] = [
  {
    historyId: "hist-1",
    title: "Arrival",
    year: 2016,
    tmdbId: null,
    provider: "youtube",
    sourceKind: "online",
    mediaId: null,
    partyId: null,
    deviceId: me,
    startedAtMs: now - 7_200_000,
    endedAtMs: now - 1_800_000,
    watchedMs: 5_400_000,
    durationMs: 6_000_000,
    completed: true,
    deleted: false,
    updatedAtMs: now - 1_800_000,
    updatedByDeviceId: me,
  },
  {
    historyId: "hist-2",
    title: "Blade Runner 2049",
    year: 2017,
    tmdbId: null,
    provider: null,
    sourceKind: "localFile",
    mediaId: null,
    partyId: null,
    deviceId: me,
    startedAtMs: now - 86_400_000,
    endedAtMs: now - 82_800_000,
    watchedMs: 2_400_000,
    durationMs: 9_600_000,
    completed: false,
    deleted: false,
    updatedAtMs: now - 82_800_000,
    updatedByDeviceId: me,
  },
];

const playlist: EpisodePlaylist = {
  playlistId: "pl-season-1",
  title: "Season 1",
  addedByDeviceId: me,
  createdAtMs: now - 3_600_000,
  updatedAtMs: now - 600_000,
  updatedByDeviceId: me,
  deleted: false,
  items: [
    {
      episodeId: "ep-1",
      ordinal: 1,
      title: "Pilot",
      sourceKind: "localFile",
      mediaId: null,
      durationMs: 1_500_000,
      watched: true,
      deleted: false,
      updatedAtMs: now - 900_000,
      updatedByDeviceId: me,
    },
    {
      episodeId: "ep-2",
      ordinal: 2,
      title: "The Long Way Round",
      sourceKind: "localFile",
      mediaId: null,
      durationMs: 1_400_000,
      watched: false,
      deleted: false,
      updatedAtMs: now - 600_000,
      updatedByDeviceId: me,
    },
  ],
};

let view: SocialView = {
  recommendations: [arrival, heat],
  history: historyRows,
  localStats: {
    deviceId: me,
    displayName: "Abhi",
    partiesJoined: 3,
    titlesWatched: 12,
    minutesWatched: 1_260,
    updatedAtMs: now,
    updatedByDeviceId: me,
  },
  peerStats: [
    {
      deviceId: "device-priya",
      displayName: "Priya",
      partiesJoined: 2,
      titlesWatched: 7,
      minutesWatched: 540,
      updatedAtMs: now,
      updatedByDeviceId: "device-priya",
    },
  ],
  totals: { participants: 2, titlesWatched: 19, minutesWatched: 1_800 },
  playlists: [playlist],
  sharePolicy: { shareHistory: true, shareStats: false },
  currentEpisode: { playlistId: "pl-season-1", episodeId: "ep-1", ordinal: 1 },
};

installIpcHarness((cmd, args) => {
  const payload = (args ?? {}) as Record<string, unknown>;
  switch (cmd) {
    case "get_social_view":
      return view;
    case "search_social": {
      const query = typeof payload.query === "string" ? payload.query : "";
      const docs: SocialSearchHit[] = [
        ...view.recommendations.map((entry) => ({
          kind: "recommendation" as const,
          documentId: entry.recommendationId,
          title: entry.title,
          note: entry.note ?? "",
          provider: entry.sourceKind,
          score: 0,
          matchedTerms: [],
        })),
        ...view.history.map((entry) => ({
          kind: "history" as const,
          documentId: entry.historyId,
          title: entry.title,
          note: "",
          provider: entry.provider ?? "",
          score: 0,
          matchedTerms: [],
        })),
        ...view.playlists.map((entry) => ({
          kind: "playlist" as const,
          documentId: entry.playlistId,
          title: entry.title,
          note: entry.items.map((item) => item.title).join(" "),
          provider: "",
          score: 0,
          matchedTerms: [],
        })),
      ];
      return fixtureSearch(query, docs);
    }
    case "vote_recommendation": {
      const value = Number(payload.value ?? 0);
      const id = typeof payload.recommendationId === "string" ? payload.recommendationId : "";
      view = {
        ...view,
        recommendations: view.recommendations.map((entry) =>
          entry.recommendationId !== id
            ? entry
            : {
                ...entry,
                votes: [
                  ...entry.votes.filter((vote) => vote.voterDeviceId !== me),
                  { voterDeviceId: me, value, updatedAtMs: Date.now(), updatedByDeviceId: me },
                ],
              },
        ),
      };
      return view;
    }
    case "add_recommendation": {
      const input = payload.input as { title: string; year: number | null };
      view = {
        ...view,
        recommendations: [
          {
            recommendationId: `rec-${String(view.recommendations.length + 1)}`,
            title: input.title,
            year: input.year,
            tmdbId: null,
            sourceKind: "online",
            mediaId: null,
            note: null,
            addedByDeviceId: me,
            addedByName: "Abhi",
            createdAtMs: Date.now(),
            updatedAtMs: Date.now(),
            updatedByDeviceId: me,
            deleted: false,
            votes: [],
          },
          ...view.recommendations,
        ],
      };
      return view;
    }
    case "set_social_share_policy":
      view = { ...view, sharePolicy: payload.policy as SocialView["sharePolicy"] };
      return view;
    case "clear_watch_history":
      view = { ...view, history: [], sharePolicy: { ...view.sharePolicy, shareHistory: false } };
      return view;
    case "advance_episode":
      return {
        kind: "hold",
        playlistId: null,
        episodeId: null,
        ordinal: null,
        fromEpisodeId: null,
        hold: "notEveryoneReady",
        message: "Holding for someone who is still catching up.",
      };
    default:
      throw new Error(`MP-TEST-001: unexpected command ${cmd}`);
  }
});

const rootElement = document.getElementById("root");
if (!rootElement) throw new Error("MP-TEST-002: missing #root element");
createRoot(rootElement).render(<MotionProvider><DiscoverView onBack={() => undefined} /></MotionProvider>);

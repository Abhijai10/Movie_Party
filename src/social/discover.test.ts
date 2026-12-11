import { describe, expect, it } from "vitest";
import type {
  EpisodeTransition,
  RecommendationVote,
  ViewingStats,
  WatchHistoryEntry,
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
  transitionAdvanced,
  voteLabel,
} from "./discover";

function vote(voterDeviceId: string, value: number): RecommendationVote {
  return { voterDeviceId, value, updatedAtMs: 1_000, updatedByDeviceId: voterDeviceId };
}

function history(overrides: Partial<WatchHistoryEntry> = {}): WatchHistoryEntry {
  return {
    historyId: "h1",
    title: "Arrival",
    year: 2016,
    tmdbId: null,
    provider: "youtube",
    sourceKind: "online",
    mediaId: "/Users/someone/Movies/arrival.mkv",
    partyId: "party-1",
    deviceId: "device-a",
    startedAtMs: 1_000,
    endedAtMs: 2_000,
    watchedMs: 5_400_000,
    durationMs: 6_000_000,
    completed: false,
    deleted: false,
    updatedAtMs: 2_000,
    updatedByDeviceId: "device-a",
    ...overrides,
  };
}

describe("vote helpers", () => {
  it("counts up and down votes and ignores withdrawn ones", () => {
    const tally = tallyVotes([vote("a", 1), vote("b", 1), vote("c", -1), vote("d", 0)]);
    expect(tally).toEqual({ up: 2, down: 1, score: 1 });
  });

  it("reads this device's own vote", () => {
    const votes = [vote("device-a", 1), vote("device-b", -1)];
    expect(myVote(votes, "device-a")).toBe(1);
    expect(myVote(votes, "device-c")).toBe(0);
  });

  it("withdraws instead of resending the same vote", () => {
    expect(nextVoteValue(1, 1)).toBe(0);
    expect(nextVoteValue(1, -1)).toBe(-1);
    expect(nextVoteValue(0, 1)).toBe(1);
    expect(nextVoteValue(-1, -1)).toBe(0);
  });

  it("labels an empty tally and a tally with downvotes", () => {
    expect(voteLabel({ up: 0, down: 0, score: 0 })).toBe("No votes yet");
    expect(voteLabel({ up: 3, down: 0, score: 3 })).toBe("3 up");
    expect(voteLabel({ up: 3, down: 1, score: 2 })).toBe("3 up · 1 down");
  });
});

describe("format helpers", () => {
  it("formats minutes at the boundaries", () => {
    expect(formatMinutes(0)).toBe("Under a minute");
    expect(formatMinutes(45)).toBe("45 min");
    expect(formatMinutes(60)).toBe("1 h");
    expect(formatMinutes(135)).toBe("2 h 15 min");
  });

  it("treats a broken number as zero", () => {
    expect(formatMinutes(Number.NaN)).toBe("Under a minute");
    expect(formatMinutes(-50)).toBe("Under a minute");
  });
});

describe("history privacy", () => {
  it("never puts a path or an address in the row subtitle", () => {
    const subtitle = historySubtitle(history());
    expect(subtitle).toBe("90% · youtube");
    expect(subtitle).not.toContain("/Users");
    expect(subtitle).not.toContain("http");
    expect(subtitle).not.toContain("party-1");
  });

  it("says watched for a completed title and names the provider", () => {
    expect(historySubtitle(history({ completed: true }))).toBe("Watched · youtube");
    expect(historySubtitle(history({ provider: null }))).toBe("90% · local file");
  });

  it("reports progress without a duration as just the source", () => {
    expect(historySubtitle(history({ durationMs: null }))).toBe("youtube");
  });
});

describe("privacy switches copy", () => {
  it("describes each combination in plain words", () => {
    expect(privacySummary({ shareHistory: false, shareStats: false })).toContain(
      "Nothing is shared",
    );
    expect(privacySummary({ shareHistory: true, shareStats: false })).toBe(
      "History is shared; statistics stay on this device.",
    );
    expect(privacySummary({ shareHistory: false, shareStats: true })).toBe(
      "Statistics are shared; history stays on this device.",
    );
    expect(privacySummary({ shareHistory: true, shareStats: true })).toBe(
      "History and statistics are shared with friends.",
    );
  });
});

describe("episode transitions", () => {
  const advance: EpisodeTransition = {
    kind: "advance",
    playlistId: "p1",
    episodeId: "e2",
    ordinal: 2,
    fromEpisodeId: "e1",
    hold: null,
    message: "Loading the next episode for everyone.",
  };
  const hold: EpisodeTransition = {
    kind: "hold",
    playlistId: null,
    hold: "notEveryoneReady",
    message: "Holding for someone who is still catching up.",
  };
  const complete: EpisodeTransition = {
    kind: "complete",
    playlistId: "p1",
    hold: null,
    message: "That was the last episode.",
  };

  it("only counts an advance as movement", () => {
    expect(transitionAdvanced(advance)).toBe(true);
    expect(transitionAdvanced(hold)).toBe(false);
    expect(transitionAdvanced(complete)).toBe(false);
  });
});

describe("statistics line", () => {
  const stats: ViewingStats = {
    deviceId: "device-a",
    displayName: "Abhi",
    partiesJoined: 3,
    titlesWatched: 1,
    minutesWatched: 260,
    updatedAtMs: 1_000,
    updatedByDeviceId: "device-a",
  };

  it("pluralises titles and formats the hours", () => {
    expect(statsLine(stats)).toBe("1 title · 4 h 20 min");
    expect(statsLine({ ...stats, titlesWatched: 4 })).toBe("4 titles · 4 h 20 min");
    expect(statsLine(null)).toBe("No viewing recorded yet");
  });
});

describe("release year", () => {
  const now = new Date("2026-12-11T00:00:00Z");

  it("accepts any year a film could have been released in", () => {
    expect(parseReleaseYear("1995", now)).toBe(1995);
    expect(parseReleaseYear(" 2016 ", now)).toBe(2016);
    expect(parseReleaseYear("1888", now)).toBe(1888);
    expect(parseReleaseYear("2027", now)).toBe(2027);
  });

  it("rejects what the form could not mean", () => {
    expect(parseReleaseYear("", now)).toBeNull();
    expect(parseReleaseYear("nineteen", now)).toBeNull();
    expect(parseReleaseYear("1995.5", now)).toBeNull();
    expect(parseReleaseYear("995", now)).toBeNull();
    expect(parseReleaseYear("1887", now)).toBeNull();
    expect(parseReleaseYear("2028", now)).toBeNull();
  });
});

describe("search hit line", () => {
  it("names the surface, the provider and the words that matched", () => {
    expect(
      searchHitLine({
        kind: "history",
        provider: "netflix",
        matchedTerms: ["bear"],
      }),
    ).toBe("Watch history · netflix · matched bear");
  });

  it("drops the parts that would be empty", () => {
    expect(
      searchHitLine({ kind: "playlist", provider: "", matchedTerms: ["season"] }),
    ).toBe("Playlist · matched season");
    expect(searchHitLine({ kind: "something-else", provider: "", matchedTerms: [] })).toBe(
      "Result",
    );
  });
});

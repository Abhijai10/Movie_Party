// M12: pure presentation helpers for the Discover surface.
//
// The ranking itself lives in Rust and is the single source of order; these
// helpers only turn merged records into labels, so the UI can never disagree
// with the backend about what the votes mean.

import type {
  EpisodeTransition,
  RecommendationVote,
  SocialSharePolicy,
  ViewingStats,
  WatchHistoryEntry,
} from "../backend/appRuntime";

export type VoteTally = { up: number; down: number; score: number };

export function tallyVotes(votes: RecommendationVote[]): VoteTally {
  let up = 0;
  let down = 0;
  for (const vote of votes) {
    if (vote.value === 1) up += 1;
    else if (vote.value === -1) down += 1;
  }
  return { up, down, score: up - down };
}

/** This device's own vote, `0` when it has not voted. */
export function myVote(votes: RecommendationVote[], deviceId: string): number {
  const mine = votes.find((vote) => vote.voterDeviceId === deviceId);
  return mine?.value ?? 0;
}

/**
 * What tapping a vote button should send.
 *
 * Tapping the arrow you already chose withdraws the vote (`0`) instead of
 * sending the same value again: the backend treats a repeated value as a
 * no-op, so without this the button would look dead.
 */
export function nextVoteValue(current: number, tapped: 1 | -1): number {
  return current === tapped ? 0 : tapped;
}

/** "3 up · 1 down", or "No votes yet". */
export function voteLabel(tally: VoteTally): string {
  if (tally.up === 0 && tally.down === 0) return "No votes yet";
  const parts: string[] = [];
  parts.push(`${String(tally.up)} up`);
  if (tally.down > 0) parts.push(`${String(tally.down)} down`);
  return parts.join(" · ");
}

/** Minutes as "2 h 15 min" / "45 min" / "Under a minute". */
export function formatMinutes(minutes: number): string {
  const safe = Number.isFinite(minutes) ? Math.max(0, Math.round(minutes)) : 0;
  if (safe === 0) return "Under a minute";
  if (safe < 60) return `${String(safe)} min`;
  const hours = Math.floor(safe / 60);
  const rest = safe % 60;
  return rest === 0
    ? `${String(hours)} h`
    : `${String(hours)} h ${String(rest)} min`;
}

/**
 * One line under a history row.
 *
 * Built only from the fields the record is allowed to hold — a title, a
 * provider id and a percentage. No address, no path, no browser title.
 */
export function historySubtitle(entry: WatchHistoryEntry): string {
  const source = entry.provider ? entry.provider.replace(/[_-]/g, " ") : "local file";
  const progress =
    entry.durationMs && entry.durationMs > 0
      ? Math.min(100, Math.round((entry.watchedMs / entry.durationMs) * 100))
      : null;
  if (entry.completed) return `Watched · ${source}`;
  if (progress !== null) return `${String(progress)}% · ${source}`;
  return source;
}

/** "Shared with friends" / "Only on this device" for the privacy switches. */
export function privacySummary(policy: SocialSharePolicy): string {
  if (policy.shareHistory && policy.shareStats) return "History and statistics are shared with friends.";
  if (policy.shareHistory) return "History is shared; statistics stay on this device.";
  if (policy.shareStats) return "Statistics are shared; history stays on this device.";
  return "Nothing is shared. Recommendations still reach friends.";
}

/** The sentence shown after asking the room to advance. */
export function transitionCopy(transition: EpisodeTransition): string {
  return transition.message;
}

/** Whether an advance actually moved the room. */
export function transitionAdvanced(transition: EpisodeTransition): boolean {
  return transition.kind === "advance";
}

/** "You: 3 titles · 4 h 20 min" for the totals panel. */
export function statsLine(stats: ViewingStats | null): string {
  if (!stats) return "No viewing recorded yet";
  const titles =
    stats.titlesWatched === 1 ? "1 title" : `${String(stats.titlesWatched)} titles`;
  return `${titles} · ${formatMinutes(stats.minutesWatched)}`;
}

/**
 * The release year typed into the propose form, or null when it is not a year a
 * film could have been released in.
 *
 * The rule is a range, not a digit count: the first surviving film is from 1888,
 * and a title cannot be released later than next year, so every value inside
 * that window is accepted and everything outside it is dropped.
 */
export function parseReleaseYear(raw: string, now: Date = new Date()): number | null {
  const text = raw.trim();
  if (!/^[0-9]+$/.test(text)) return null;
  const parsed = Number.parseInt(text, 10);
  if (!Number.isFinite(parsed)) return null;
  const latest = now.getFullYear() + 1;
  return parsed >= 1888 && parsed <= latest ? parsed : null;
}

/** The surface a search hit came from, in the words the list shows. */
export function searchHitKindLabel(kind: string): string {
  switch (kind) {
    case "recommendation":
      return "Recommendation";
    case "history":
      return "Watch history";
    case "playlist":
      return "Playlist";
    default:
      return "Result";
  }
}

/**
 * "Watch history · netflix · matched bear" — the explanation line under a hit.
 *
 * The matched terms are shown rather than hidden, so a result the reader did not
 * expect says which word of theirs found it.
 */
export function searchHitLine(hit: {
  kind: string;
  provider: string;
  matchedTerms: string[];
}): string {
  const parts = [searchHitKindLabel(hit.kind)];
  if (hit.provider.length > 0) parts.push(hit.provider);
  if (hit.matchedTerms.length > 0) parts.push(`matched ${hit.matchedTerms.join(", ")}`);
  return parts.join(" · ");
}

import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

/**
 * Discover has no DOM test harness (the app runs inside Tauri), so the wiring
 * that matters is pinned here by reading the source.
 *
 * The invariants: the screen reads the merged view from the backend (the
 * ranking lives in Rust, never in React), every vote goes through the command
 * that records the stamp peers merge on, the privacy switches exist and can be
 * turned off, deleting history asks first, and nothing from a record is ever
 * rendered as a link.
 */

function source(file: string): string {
  return readFileSync(file, "utf8");
}

function code(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
}

const VIEW = code(source("src/views/DiscoverView.tsx"));

describe("Discover view wiring", () => {
  it("loads the merged social view from the backend", () => {
    expect(VIEW).toContain("getSocialView");
    expect(VIEW).toContain("useEffect");
  });

  it("sends every vote through the backend command that stamps it", () => {
    expect(VIEW).toContain("voteRecommendation(id, value)");
    expect(VIEW).toContain("nextVoteValue(mine, 1)");
    expect(VIEW).toContain("nextVoteValue(mine, -1)");
    expect(VIEW).toContain("aria-pressed");
  });

  it("offers both privacy switches and writes them back", () => {
    expect(VIEW).toContain("setSocialSharePolicy");
    expect(VIEW).toContain("shareHistory");
    expect(VIEW).toContain("shareStats");
    expect(VIEW).toContain("type=\"checkbox\"");
  });

  it("asks before deleting watch history", () => {
    expect(VIEW).toContain("setConfirming(true)");
    expect(VIEW).toContain("clearWatchHistory");
    expect(VIEW).toContain("Delete everything");
    expect(VIEW).toContain("Keep it");
  });

  it("advances episodic playlists through the host-authoritative command", () => {
    expect(VIEW).toContain("advanceEpisode(playlistId, currentEpisodeId)");
    expect(VIEW).toContain("transitionCopy(transition)");
    expect(VIEW).toContain("role=\"status\"");
  });

  it("never renders a record as a link or an image from a record field", () => {
    expect(VIEW).not.toContain("href=");
    expect(VIEW).not.toContain("<a ");
    expect(VIEW).not.toContain("dangerouslySetInnerHTML");
  });

  it("labels the lists and the vote buttons for a screen reader", () => {
    expect(VIEW).toContain("aria-label=\"Recommendations, best first\"");
    expect(VIEW).toContain("aria-label={`Upvote ${entry.title}`}");
    expect(VIEW).toContain("aria-label={`Downvote ${entry.title}`}");
    expect(VIEW).toContain("aria-current");
  });
});

describe("Discover is reachable", () => {
  it("the shell routes the DISCOVER screen to the real view", () => {
    const shell = code(source("src/components/AppShell.tsx"));
    expect(shell).toContain("DiscoverView");
    expect(shell).toContain("appScreen === \"DISCOVER\"");
    expect(shell).toContain("onOpenDiscover={goDiscover}");
  });

  it("the home screen offers the entry point", () => {
    const home = code(source("src/views/HomeView.tsx"));
    expect(home).toContain("onOpenDiscover");
    expect(home).toContain("home-discover-btn");
  });
});
describe("Discover search runs on the local index", () => {
  it("asks the backend for ranked hits instead of filtering in React", () => {
    expect(VIEW).toContain("searchSocial(");
    expect(VIEW).toContain("(results ?? []).map(");
    expect(VIEW).not.toContain("entry.title.includes(");
  });

  it("shows which words matched, and where the result came from", () => {
    expect(VIEW).toContain("searchHitLine(hit)");
  });
});

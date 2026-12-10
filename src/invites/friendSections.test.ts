import { describe, expect, it } from "vitest";
import type { StoredFriend, TailnetPeersView } from "../backend/appRuntime";
import { friendSections, networkSummaryCopy, presenceFor } from "./friendSections";

function friend(peerKey: string, connectionState: StoredFriend["connectionState"]): StoredFriend {
  return {
    peerKey,
    displayName: peerKey,
    ip: null,
    addedAtMs: 1,
    lastVerifiedAtMs: null,
    lastPath: null,
    lastLatencyMs: null,
    connectionState,
  };
}

function view(entries: Array<{ peerKey: string; online: boolean }>): TailnetPeersView {
  return {
    candidates: entries.map((entry) => ({
      peerKey: entry.peerKey,
      displayName: entry.peerKey,
      ip: null,
      online: entry.online,
      path: entry.online ? "direct" : "offline",
    })),
    saved: [],
  };
}

describe("presence", () => {
  it("is unknown when the peer table was never read", () => {
    expect(presenceFor(friend("rohan", "TAILSCALE_JOINED"), null)).toBe("unknown");
  });

  it("is unknown for an invited device, never offline", () => {
    expect(presenceFor(friend("rohan", "INVITED"), view([]))).toBe("unknown");
  });

  it("is online only from a live reading", () => {
    expect(presenceFor(friend("rohan", "TAILSCALE_JOINED"), view([{ peerKey: "rohan", online: true }]))).toBe(
      "online",
    );
  });

  it("is offline when a successful reading omits the peer", () => {
    expect(presenceFor(friend("rohan", "TAILSCALE_JOINED"), view([]))).toBe("offline");
    expect(
      presenceFor(friend("rohan", "TAILSCALE_JOINED"), view([{ peerKey: "rohan", online: false }])),
    ).toBe("offline");
  });
});

describe("friendSections", () => {
  const online = friend("ana", "MOVIE_PARTY_VERIFIED");
  const offline = friend("bo", "TAILSCALE_JOINED");
  const invited = friend("cy", "INVITED");
  const blocked = friend("di", "TAILSCALE_JOINED");
  const removed = friend("eli", "INVITED");

  it("groups by honest presence, in online → offline → unknown order", () => {
    const sections = friendSections(
      [offline, invited, online],
      view([
        { peerKey: "ana", online: true },
        { peerKey: "bo", online: false },
      ]),
      {},
    );
    expect(sections.map((section) => section.id)).toEqual(["online", "offline", "unknown"]);
    expect(sections[0]?.friends).toEqual([online]);
    expect(sections[1]?.friends).toEqual([offline]);
    expect(sections[2]?.friends).toEqual([invited]);
  });

  it("puts a verified friend in Offline when the live reading omits them", () => {
    const sections = friendSections([online], view([]), {});
    expect(sections.map((section) => section.id)).toEqual(["offline"]);
  });

  it("keeps blocked and removed devices out of presence sections", () => {
    const sections = friendSections(
      [online, blocked, removed],
      view([{ peerKey: "ana", online: true }]),
      { di: "BLOCKED", eli: "REMOVED" },
    );
    expect(sections.map((section) => section.id)).toEqual(["online", "blocked"]);
    expect(sections[1]?.friends).toEqual([blocked, removed]);
  });

  it("omits empty sections instead of showing false headings", () => {
    expect(friendSections([], null, {})).toEqual([]);
  });
});

describe("networkSummaryCopy", () => {
  it("never claims a failure while the reading is in flight", () => {
    const copy = networkSummaryCopy(null);
    expect(copy.tone).toBe("waiting");
    expect(copy.label).not.toMatch(/failed|offline/i);
  });

  it("says setup is done once READY", () => {
    const copy = networkSummaryCopy("READY");
    expect(copy.label).toBe("Private network ready");
    expect(copy.detail).toContain("No setup is needed again");
  });

  it("keeps the normal view free of Tailscale jargon", () => {
    for (const state of [null, "READY", "STOPPED", "NEEDS_LOGIN", "DAEMON_UNAVAILABLE"]) {
      expect(networkSummaryCopy(state).label).not.toMatch(/tailscale|tailnet|magicdns/i);
      expect(networkSummaryCopy(state).detail).not.toMatch(/tailscale|tailnet|magicdns/i);
    }
  });
});

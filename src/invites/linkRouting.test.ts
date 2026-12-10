import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  classifyInviteLink,
  recallPendingRoomInvite,
  rememberPendingRoomInvite,
  routeInviteTarget,
} from "./linkRouting";

const ROOM_CODE = "AbCdEfGhIjKlMnOp";
const NOW = 1_700_000_000_000;

function roomLink(expiresAtMs = NOW + 3_600_000): string {
  const descriptor = Buffer.from(
    JSON.stringify({
      v: 1,
      protocol_major: 1,
      protocol_minor: 0,
      room_id: ROOM_CODE,
      host_ip: "100.64.0.2",
      host_port: 41234,
      expires_at_ms: expiresAtMs,
    }),
    "utf8",
  ).toString("base64url");
  return `movieparty://join/${ROOM_CODE}#${descriptor}`;
}

class MemoryStorage {
  private readonly values = new Map<string, string>();
  getItem(key: string): string | null {
    return this.values.get(key) ?? null;
  }
  setItem(key: string, value: string): void {
    this.values.set(key, value);
  }
  removeItem(key: string): void {
    this.values.delete(key);
  }
}

beforeEach(() => {
  vi.stubGlobal("localStorage", new MemoryStorage());
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("invite link classification (friend vs room)", () => {
  it("routes a signed friend link to the Friends screen only", () => {
    const target = classifyInviteLink("movieparty://friend/abc123", NOW);
    expect(target.kind).toBe("friend");
    const route = routeInviteTarget(target);
    expect(route).toEqual({
      screen: "FRIENDS",
      friendInvite: "movieparty://friend/abc123",
      roomInvite: "",
      error: null,
    });
  });

  it("routes a room link to Join and clears any friend invite", () => {
    const route = routeInviteTarget(classifyInviteLink(roomLink(), NOW));
    expect(route.screen).toBe("JOIN");
    expect(route.friendInvite).toBeNull();
    if (route.screen === "JOIN") {
      expect(route.error).toBeNull();
      expect(route.remember).toBe(roomLink());
    }
  });

  it("never applies both kinds at once (switching is lossless)", () => {
    const friendFirst = routeInviteTarget(classifyInviteLink("movieparty://friend/abc", NOW));
    const roomSecond = routeInviteTarget(classifyInviteLink(roomLink(), NOW));
    // Each transition fully specifies the other field, so no stale value survives.
    expect(friendFirst.screen === "FRIENDS" ? friendFirst.roomInvite : "x").toBe("");
    expect(roomSecond.screen === "JOIN" ? roomSecond.friendInvite : "x").toBeNull();

    const roomThenFriend = routeInviteTarget(classifyInviteLink("movieparty://friend/def", NOW));
    expect(roomThenFriend.screen === "FRIENDS" ? roomThenFriend.roomInvite : "x").toBe("");
  });

  it("rejects an expired room link instead of opening the join screen silently", () => {
    const target = classifyInviteLink(roomLink(NOW - 1), NOW);
    const route = routeInviteTarget(target);
    expect(route.screen).toBe("JOIN");
    if (route.screen === "JOIN") {
      expect(route.error).toBe("That invitation has expired. Ask the host for a fresh link.");
      expect(route.remember).toBeNull();
    }
  });

  it("gives malformed links a stable message and does not remember them", () => {
    for (const bad of [
      "https://example.com/join/abc",
      "movieparty://join/",
      "movieparty://",
      "movieparty://friend/",
      `movieparty://join/${ROOM_CODE}#${"!".repeat(10)}`,
    ]) {
      const route = routeInviteTarget(classifyInviteLink(bad, NOW));
      expect(route.screen).toBe("JOIN");
      if (route.screen === "JOIN") {
        expect(route.error).toBeTruthy();
        expect(route.remember).toBeNull();
        expect(route.friendInvite).toBeNull();
      }
    }
  });

  it("rejects whitespace inside a friend link", () => {
    const target = classifyInviteLink("movieparty://friend/abc def", NOW);
    expect(target.kind).toBe("invalid");
  });

  it("rejects over-long links before parsing", () => {
    const target = classifyInviteLink("movieparty://join/abc#" + "A".repeat(5000), NOW);
    expect(target.kind).toBe("invalid");
  });
});

describe("restart recovery of a room invitation", () => {
  it("remembers only a valid link and recalls it on the next launch", () => {
    expect(recallPendingRoomInvite()).toBeNull();
    rememberPendingRoomInvite(roomLink());
    expect(recallPendingRoomInvite()).toBe(roomLink());
    rememberPendingRoomInvite(null);
    expect(recallPendingRoomInvite()).toBeNull();
  });

  it("ignores a stored value that is not a room link", () => {
    localStorage.setItem("mp_pending_room_invite", "movieparty://friend/abc");
    expect(recallPendingRoomInvite()).toBeNull();
  });
});

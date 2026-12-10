import type {
  FriendshipState,
  StoredFriend,
  TailnetPeersView,
} from "../backend/appRuntime";

/**
 * Presence and the friend list's sections.
 *
 * Presence is a live reading, never persisted. Three answers are possible and
 * they are deliberately distinct:
 *   online  — the peer table says the device is connected now
 *   offline — the peer is absent from a successful reading
 *   unknown — there is no reading at all, or the device has not joined yet
 * Nothing here returns "online" from a stale verification flag; the row still
 * shows "Connection verified" from the saved probe, which is history, not
 * presence.
 */

export type FriendPresence = "online" | "offline" | "unknown";

export function presenceFor(friend: StoredFriend, view: TailnetPeersView | null): FriendPresence {
  if (friend.connectionState === "INVITED") return "unknown";
  if (view == null) return "unknown";
  const candidate = view.candidates.find((entry) => entry.peerKey === friend.peerKey);
  if (candidate == null) return "offline";
  return candidate.online ? "online" : "offline";
}

export type FriendSectionId = "online" | "offline" | "unknown" | "blocked";

export type FriendSection = {
  id: FriendSectionId;
  title: string;
  hint: string;
  friends: StoredFriend[];
};

const SECTION_COPY: Record<FriendSectionId, { title: string; hint: string }> = {
  online: {
    title: "Online",
    hint: "Their device is on your private network right now.",
  },
  offline: {
    title: "Offline",
    hint: "Not reachable right now. They can still be invited to a party.",
  },
  unknown: {
    title: "Presence unknown",
    hint: "Movie Party has no current reading for these devices — not a claim that they are away.",
  },
  blocked: {
    title: "Blocked and removed",
    hint: "These devices cannot send you invitations until you unblock them.",
  },
};

/**
 * Group a saved-friend list into the screen's sections. Order inside a section
 * keeps the caller's order (saved order → recently verified first).
 */
export function friendSections(
  friends: readonly StoredFriend[],
  view: TailnetPeersView | null,
  trust: Record<string, FriendshipState>,
): FriendSection[] {
  const buckets: Record<FriendSectionId, StoredFriend[]> = {
    online: [],
    offline: [],
    unknown: [],
    blocked: [],
  };

  for (const friend of friends) {
    const state = trust[friend.peerKey];
    if (state === "BLOCKED" || state === "REMOVED") {
      buckets.blocked.push(friend);
      continue;
    }
    buckets[presenceFor(friend, view)].push(friend);
  }

  const order: FriendSectionId[] = ["online", "offline", "unknown", "blocked"];
  return order
    .filter((id) => buckets[id].length > 0)
    .map((id) => ({
      id,
      title: SECTION_COPY[id].title,
      hint: SECTION_COPY[id].hint,
      friends: buckets[id],
    }));
}

/**
 * Plain-language summary of the private network, for the normal (non
 * troubleshooting) view. `null` readiness is "checking", never a failure.
 */
export function networkSummaryCopy(state: string | null): {
  label: string;
  detail: string;
  tone: "ready" | "waiting" | "off";
} {
  if (state == null) {
    return {
      label: "Checking your private network…",
      detail: "Movie Party is reading this device's connection.",
      tone: "waiting",
    };
  }
  if (state === "READY") {
    return {
      label: "Private network ready",
      detail: "Friends can reach this device. No setup is needed again.",
      tone: "ready",
    };
  }
  if (state === "STOPPED" || state === "NOT_INSTALLED" || state === "NEEDS_LOGIN") {
    return {
      label: "Private network not ready",
      detail: "Add a friend first — Movie Party will walk through the one-time setup.",
      tone: "off",
    };
  }
  return {
    label: "Private network needs attention",
    detail: "Open Troubleshooting for the exact next step.",
    tone: "waiting",
  };
}

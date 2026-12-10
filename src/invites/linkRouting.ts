import { parseMoviePartyInvite } from "./deepLinks";
import { previewRoomInvite, type RoomInvitePreview } from "./roomPreview";

/**
 * One decision for every incoming `movieparty://` link.
 *
 * Friend invitations and room invitations are different destinations with
 * different state. Routing them through one classifier keeps a late or
 * out-of-order link from leaving both surfaces half-open: the caller applies
 * exactly one target and clears the other.
 */

export const FRIEND_INVITE_PREFIX = "movieparty://friend/";
const MAX_LINK_LENGTH = 4096;

export type InviteLinkTarget =
  | { kind: "friend"; link: string }
  | { kind: "room"; link: string; preview: RoomInvitePreview }
  | { kind: "invalid"; link: string; message: string };

export function isFriendInviteLink(input: string): boolean {
  return input.trim().toLowerCase().startsWith(FRIEND_INVITE_PREFIX);
}

export function classifyInviteLink(input: string, nowMs = Date.now()): InviteLinkTarget {
  const value = input.trim();

  if (value.length > MAX_LINK_LENGTH) {
    return { kind: "invalid", link: value, message: "That invite link is too long." };
  }

  if (isFriendInviteLink(value)) {
    const payload = value.slice(value.indexOf("friend/") + "friend/".length);
    if (!payload || /\s/.test(value)) {
      return {
        kind: "invalid",
        link: value,
        message: "That friend invitation is incomplete. Ask them for a fresh link.",
      };
    }
    return { kind: "friend", link: value };
  }

  const room = parseMoviePartyInvite(value);
  if (!room.ok) {
    return { kind: "invalid", link: value, message: room.message };
  }

  return { kind: "room", link: value, preview: previewRoomInvite(value, nowMs) };
}

const PENDING_ROOM_INVITE_KEY = "mp_pending_room_invite";

export type InviteRoute =
  | { screen: "FRIENDS"; friendInvite: string; roomInvite: ""; error: null }
  | {
      screen: "JOIN";
      friendInvite: null;
      roomInvite: string;
      error: string | null;
      /** Only a previewable link is worth restoring after a restart. */
      remember: string | null;
    };

/**
 * The state transition for one target. Both invite kinds are always fully
 * specified, so applying a route cannot leave the other one half-set.
 */
export function routeInviteTarget(target: InviteLinkTarget): InviteRoute {
  if (target.kind === "friend") {
    return { screen: "FRIENDS", friendInvite: target.link, roomInvite: "", error: null };
  }
  if (target.kind === "invalid") {
    return {
      screen: "JOIN",
      friendInvite: null,
      roomInvite: target.link,
      error: target.message,
      remember: null,
    };
  }
  if (!target.preview.ok) {
    return {
      screen: "JOIN",
      friendInvite: null,
      roomInvite: target.link,
      error: target.preview.message,
      remember: null,
    };
  }
  return {
    screen: "JOIN",
    friendInvite: null,
    roomInvite: target.link,
    error: null,
    remember: target.link,
  };
}


/**
 * Remember the last room invitation the user opened, so an application
 * restart or a dropped connection lands back on the preview instead of an
 * empty join form. It is a convenience only: joining still re-parses and
 * re-validates the link in Rust.
 */
export function rememberPendingRoomInvite(link: string | null): void {
  try {
    if (link == null) {
      localStorage.removeItem(PENDING_ROOM_INVITE_KEY);
    } else {
      localStorage.setItem(PENDING_ROOM_INVITE_KEY, link);
    }
  } catch {
    // storage unavailable — restart recovery is best effort
  }
}

export function recallPendingRoomInvite(): string | null {
  try {
    const stored = localStorage.getItem(PENDING_ROOM_INVITE_KEY);
    return stored != null && stored.startsWith("movieparty://join/") ? stored : null;
  } catch {
    return null;
  }
}

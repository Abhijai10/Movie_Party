import { parseMoviePartyInvite } from "./deepLinks";

/**
 * Read-only preview of a room invitation.
 *
 * The Rust `room::invite::parse_invite` stays the authority: it validates the
 * room id, join secret, fingerprint, protocol window and expiry before a join
 * is attempted. This module only decodes the same descriptor so the join
 * screen can show what the user is about to open, and so an expired or
 * malformed link is rejected before a network attempt is made.
 */

export const INVITE_DESCRIPTOR_VERSION = 1;
export const SUPPORTED_PROTOCOL_MAJOR = 1;
export const SUPPORTED_PROTOCOL_MINOR = 0;

export type RoomInvitePreview =
  | {
      ok: true;
      roomCode: string;
      protocolMajor: number;
      protocolMinor: number;
      hostAddress: string | null;
      /** Advisory identity hint for review only; Rust validates the actual link. */
      hostDeviceId: string | null;
      expiresAtMs: number;
      expiresInMs: number;
    }
  | {
      ok: false;
      reason: "malformed" | "incompatible" | "expired";
      message: string;
    };

type DescriptorShape = {
  v?: unknown;
  protocol_major?: unknown;
  protocol_minor?: unknown;
  room_id?: unknown;
  host_device_id?: unknown;
  host_ip?: unknown;
  host_port?: unknown;
  expires_at_ms?: unknown;
};

function decodeBase64Url(value: string): string | null {
  if (!/^[A-Za-z0-9_-]+$/.test(value)) return null;
  const padded = value.replace(/-/g, "+").replace(/_/g, "/");
  const pad = (4 - (padded.length % 4)) % 4;
  try {
    const binary = atob(padded + "=".repeat(pad));
    const bytes = Uint8Array.from(binary, (char) => char.charCodeAt(0));
    return new TextDecoder().decode(bytes);
  } catch {
    return null;
  }
}

/** Decode the fragment without trusting it: unknown types are rejected. */
export function previewRoomInvite(input: string, nowMs = Date.now()): RoomInvitePreview {
  const parsed = parseMoviePartyInvite(input);
  if (!parsed.ok) {
    return { ok: false, reason: "malformed", message: parsed.message };
  }

  const value = input.trim();
  const hashIndex = value.indexOf("#");
  if (hashIndex < 0 || hashIndex === value.length - 1) {
    return {
      ok: false,
      reason: "malformed",
      message: "That invitation is missing its details. Ask the host for a fresh link.",
    };
  }

  const json = decodeBase64Url(value.slice(hashIndex + 1));
  if (json == null) {
    return {
      ok: false,
      reason: "malformed",
      message: "That invitation's details are unreadable. Ask the host for a fresh link.",
    };
  }

  let descriptor: DescriptorShape;
  try {
    descriptor = JSON.parse(json) as DescriptorShape;
  } catch {
    return {
      ok: false,
      reason: "malformed",
      message: "That invitation's details are unreadable. Ask the host for a fresh link.",
    };
  }

  if (
    typeof descriptor.v !== "number" ||
    typeof descriptor.protocol_major !== "number" ||
    typeof descriptor.protocol_minor !== "number" ||
    typeof descriptor.room_id !== "string" ||
    typeof descriptor.expires_at_ms !== "number"
  ) {
    return {
      ok: false,
      reason: "malformed",
      message: "That invitation is incomplete. Ask the host for a fresh link.",
    };
  }

  if (descriptor.v !== INVITE_DESCRIPTOR_VERSION) {
    return {
      ok: false,
      reason: "incompatible",
      message: "This version of Movie Party can't read that invitation.",
    };
  }

  if (
    descriptor.protocol_major !== SUPPORTED_PROTOCOL_MAJOR ||
    descriptor.protocol_minor > SUPPORTED_PROTOCOL_MINOR
  ) {
    return {
      ok: false,
      reason: "incompatible",
      message: "The host is on a different Movie Party version. Update both devices and ask for a fresh link.",
    };
  }

  if (descriptor.room_id !== parsed.roomCode) {
    return {
      ok: false,
      reason: "malformed",
      message: "That invitation's room code does not match its details. Ask the host for a fresh link.",
    };
  }

  if (descriptor.expires_at_ms <= 0) {
    return {
      ok: false,
      reason: "expired",
      message: "That invitation has no valid expiry. Ask the host for a fresh link.",
    };
  }

  const expiresInMs = descriptor.expires_at_ms - nowMs;
  if (expiresInMs <= 0) {
    return {
      ok: false,
      reason: "expired",
      message: "That invitation has expired. Ask the host for a fresh link.",
    };
  }

  const hostIp = typeof descriptor.host_ip === "string" ? descriptor.host_ip : null;
  const hostPort = typeof descriptor.host_port === "number" ? descriptor.host_port : null;
  const hostAddress = hostIp != null && hostPort != null ? `${formatHost(hostIp)}:${String(hostPort)}` : null;

  return {
    ok: true,
    roomCode: parsed.roomCode,
    protocolMajor: descriptor.protocol_major,
    protocolMinor: descriptor.protocol_minor,
    hostAddress,
    hostDeviceId: typeof descriptor.host_device_id === "string" ? descriptor.host_device_id : null,
    expiresAtMs: descriptor.expires_at_ms,
    expiresInMs,
  };
}

/** "192.0.2.4" → "192.0.2.4", "fd7a::1" → "[fd7a::1]" (display only). */
function formatHost(ip: string): string {
  return ip.includes(":") ? `[${ip}]` : ip;
}

/** Budget wording for the preview card ("Expires in 23 hours"). */
export function inviteExpiryCopy(expiresInMs: number): string {
  if (expiresInMs <= 0) return "Expired";
  const minutes = Math.floor(expiresInMs / 60_000);
  if (minutes < 1) return "Expires in less than a minute";
  if (minutes < 60) return `Expires in ${String(minutes)} min`;
  const hours = Math.floor(minutes / 60);
  if (hours < 24) return `Expires in ${String(hours)} hour${hours === 1 ? "" : "s"}`;
  const days = Math.floor(hours / 24);
  return `Expires in ${String(days)} day${days === 1 ? "" : "s"}`;
}

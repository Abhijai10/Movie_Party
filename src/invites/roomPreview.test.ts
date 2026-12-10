import { describe, expect, it } from "vitest";
import { inviteExpiryCopy, previewRoomInvite } from "./roomPreview";

const ROOM_CODE = "AbCdEfGhIjKlMnOp";
const NOW = 1_700_000_000_000;

function encodeDescriptor(overrides: Record<string, unknown> = {}): string {
  const descriptor = {
    v: 1,
    protocol_major: 1,
    protocol_minor: 0,
    room_id: ROOM_CODE,
    host_ip: "100.64.0.2",
    host_port: 41234,
    join_secret: "A".repeat(43),
    fp: "B".repeat(64),
    expires_at_ms: NOW + 3_600_000,
    ...overrides,
  };
  return Buffer.from(JSON.stringify(descriptor), "utf8").toString("base64url");
}

function inviteLink(overrides: Record<string, unknown> = {}): string {
  return `movieparty://join/${ROOM_CODE}#${encodeDescriptor(overrides)}`;
}

describe("room invitation preview", () => {
  it("reads a valid invitation without treating it as a join", () => {
    const preview = previewRoomInvite(inviteLink(), NOW);
    expect(preview.ok).toBe(true);
    if (!preview.ok) return;
    expect(preview.roomCode).toBe(ROOM_CODE);
    expect(preview.hostAddress).toBe("100.64.0.2:41234");
    expect(preview.expiresInMs).toBe(3_600_000);
  });

  it("rejects an expired link with expiry wording", () => {
    const preview = previewRoomInvite(inviteLink({ expires_at_ms: NOW - 1 }), NOW);
    expect(preview).toEqual({
      ok: false,
      reason: "expired",
      message: "That invitation has expired. Ask the host for a fresh link.",
    });
  });

  it("rejects an invitation with no expiry at all", () => {
    const preview = previewRoomInvite(inviteLink({ expires_at_ms: 0 }), NOW);
    expect(preview.ok).toBe(false);
    if (!preview.ok) expect(preview.reason).toBe("expired");
  });

  it("rejects a malformed link before a network attempt", () => {
    for (const bad of [
      "",
      "not a link",
      "https://movieparty.example/join/abc",
      "movieparty://join/",
      `movieparty://join/${ROOM_CODE}`,
      `movieparty://join/${ROOM_CODE}#%%%`,
    ]) {
      const preview = previewRoomInvite(bad, NOW);
      expect(preview.ok).toBe(false);
      if (!preview.ok) expect(preview.reason).toBe("malformed");
    }
  });

  it("rejects a descriptor that does not match the room code in the link", () => {
    const preview = previewRoomInvite(inviteLink({ room_id: "DifferentRoom1234" }), NOW);
    expect(preview.ok).toBe(false);
    if (!preview.ok) expect(preview.reason).toBe("malformed");
  });

  it("rejects a future protocol major instead of pretending compatibility", () => {
    const preview = previewRoomInvite(inviteLink({ protocol_major: 2 }), NOW);
    expect(preview.ok).toBe(false);
    if (!preview.ok) expect(preview.reason).toBe("incompatible");
  });

  it("rejects an unknown descriptor version", () => {
    const preview = previewRoomInvite(inviteLink({ v: 99 }), NOW);
    expect(preview.ok).toBe(false);
    if (!preview.ok) expect(preview.reason).toBe("incompatible");
  });

  it("accepts a missing host address but does not invent one", () => {
    const preview = previewRoomInvite(inviteLink({ host_ip: null, host_port: null }), NOW);
    expect(preview.ok).toBe(true);
    if (preview.ok) expect(preview.hostAddress).toBeNull();
  });
});

describe("inviteExpiryCopy", () => {
  it("keeps every bucket inside its own range", () => {
    expect(inviteExpiryCopy(0)).toBe("Expired");
    expect(inviteExpiryCopy(59_000)).toBe("Expires in less than a minute");
    expect(inviteExpiryCopy(60_000)).toBe("Expires in 1 min");
    expect(inviteExpiryCopy(59 * 60_000)).toBe("Expires in 59 min");
    expect(inviteExpiryCopy(60 * 60_000)).toBe("Expires in 1 hour");
    expect(inviteExpiryCopy(23 * 3_600_000)).toBe("Expires in 23 hours");
    expect(inviteExpiryCopy(24 * 3_600_000)).toBe("Expires in 1 day");
    expect(inviteExpiryCopy(3 * 24 * 3_600_000)).toBe("Expires in 3 days");
  });
});

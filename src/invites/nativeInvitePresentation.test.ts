import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it, vi } from "vitest";
import { IncomingInvitation } from "./IncomingInvitation";
import { checkFriendBeforeSwitch, describeNativeInvite, pendingInviteNotice } from "./nativeInvitePresentation";

const NOW = 1_700_000_000_000, ROOM_CODE = "AbCdEfGhIjKlMnOp";
const room = (host = "peer", expires = NOW + 1000) =>
  `movieparty://join/${ROOM_CODE}#${Buffer.from(JSON.stringify({
    v: 1, protocol_major: 1, protocol_minor: 0, room_id: ROOM_CODE,
    host_device_id: host, expires_at_ms: expires,
  })).toString("base64url")}`;

const markup = (raw: string, localDeviceId?: string) => {
  const copy = describeNativeInvite(raw, null, localDeviceId, NOW);
  const noop = () => Promise.resolve();
  return renderToStaticMarkup(createElement(IncomingInvitation, { ...copy, onOpen: noop, onDismiss: noop }));
};

describe("M31A visible native invitation outcomes", () => {
  it("uses different review destinations and does not expose the raw link in the modal", () => {
    const friend = "movieparty://friend/fixture";
    expect(markup(friend)).toContain("Friend invitation");
    expect(markup(room())).toContain("Party invitation");
    expect(markup(friend)).not.toContain("movieparty://");
    expect(markup(room())).toContain("Review invitation");
    expect(describeNativeInvite(friend, null, undefined, NOW).route.screen).toBe("FRIENDS");
    expect(describeNativeInvite(room(), null, undefined, NOW).route.screen).toBe("JOIN");
  });

  it("offers a close-only message for expired, own, and incomplete links", () => {
    const expired = markup(room("peer", NOW - 1));
    expect(expired).toContain("has expired");
    expect(expired).not.toContain("Review invitation");
    const own = markup(room("own"), "own");
    expect(own).toContain("This is your invitation");
    expect(own).not.toContain("Review invitation");
    expect(markup("MOVIEPARTY://FRIEND/")).toContain("is incomplete");
  });

  it("requires explicit review while watching; a disconnected guest may review its host's new endpoint", () => {
    const watching={id:"previous",generation:2,isHost:false};
    expect(describeNativeInvite(room(),watching,undefined,NOW).openLabel).toBe("Leave and review");
    const same={id:ROOM_CODE,generation:2,isHost:false};
    expect(describeNativeInvite(room(),same,undefined,NOW).openLabel).toBeNull();
    expect(describeNativeInvite(room(),{...same,reconnecting:true},undefined,NOW).openLabel).toBe("Leave and review");
    expect(describeNativeInvite(room(),{...same,isHost:true,reconnecting:true},undefined,NOW).openLabel).toBeNull();
  });

  it("does not promise acceptance while waiting for Tailscale or first-run setup", () => {
    expect(pendingInviteNotice(true, false, false)).toContain("Connect Tailscale");
    expect(pendingInviteNotice(true, false, true)).toContain("Finish setup");
    expect(pendingInviteNotice(true, true, true)).toBeNull();
    expect(pendingInviteNotice(false, false, false)).toBeNull();
  });

  it.each([
    ["MP-FRIEND-004", /expired/i],
    ["MP-FRIEND-005", /revoked/i],
    ["MP-FRIEND-009", /own invitation/i],
  ])("shows safe copy for an ordinary friend preview refusal (%s)", async (code, message) => {
    const preview = vi.fn().mockRejectedValue(code);
    await expect(checkFriendBeforeSwitch("movieparty://friend/fixture", preview)).rejects.toThrow(message);
    expect(preview).toHaveBeenCalledOnce();
  });
});

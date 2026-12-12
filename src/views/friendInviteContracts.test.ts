import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

/**
 * Batch 8/9 left one acceptance path, and these are the repository invariants
 * that keep it that way.
 *
 * What went wrong before: the Friends screen handed out the *unsigned*
 * identity-only link (`{n, pk}`) while the acceptance verifier rejected exactly
 * that shape as `MP-FRIEND-002`, and the screen pre-validated pasted links with
 * its own parser — so a signed invitation was refused by the client before the
 * Rust verifier ever saw it. Both halves are pinned here.
 */

function code(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
}

describe("friend invitation integrity", () => {
  it("hands out the signed invitation, not the legacy identity card", () => {
    const view = code(readFileSync("src/views/FriendsView.tsx", "utf8"));
    expect(view).toContain("requestSignedFriendInvite(");
    expect(view).not.toContain("friendInviteLink(");
    expect(view).not.toContain("buildFriendInviteLink");
  });

  it("lets the Rust verifier decide whether a link is acceptable", () => {
    const view = code(readFileSync("src/views/FriendsView.tsx", "utf8"));
    expect(view).toContain("previewFriendInvite(");
    // No second parser in the screen: a local one rejected valid signed links.
    expect(view).not.toContain("parseFriendInvite");
    const deepLinks = code(readFileSync("src/invites/deepLinks.ts", "utf8"));
    expect(deepLinks).not.toContain("parseFriendInvite");
    expect(deepLinks).not.toContain("buildFriendInviteLink");
  });

  it("cannot reach a command that creates a friend without a decision", () => {
    const bridge = code(readFileSync("src/backend/appRuntime.ts", "utf8"));
    for (const retired of ['"add_friend"', '"accept_friend_invite"', '"friend_invite_link"']) {
      expect(bridge, `${retired} must stay retired`).not.toContain(retired);
    }
    // The consent-correct pair is what remains.
    expect(bridge).toContain('invoke<IncomingInvite>("preview_friend_invite"');
    expect(bridge).toContain('invoke<AcceptanceResult>("accept_friend_invitation"');
  });
});

/**
 * The acceptance a person actually performs. The harness answered every command
 * with the generic fallback, so `accept_friend_invitation` resolved to `null`,
 * the screen read `friend.displayName` off it and the review card vanished into
 * "That decision didn't go through." even though nothing had failed.
 */
describe("friends fixture acceptance", () => {
  it("answers the accept command with the signed result, not a bare friend or the fallback", () => {
    const fixture = code(readFileSync("src/test-ui/friends.fixture.tsx", "utf8"));
    const handler =
      fixture.match(
        /case "accept_friend_invitation":([\s\S]*?)case "decline_friend_invitation"/,
      )?.[1] ?? "";
    expect(handler, "the harness must answer acceptance, not fall through to null").not.toBe("");
    expect(handler).toContain('displayName: "Rohan"');
    expect(handler).toContain('peerKey: "rohan.tailc930b7.ts.net."');
    expect(handler).toContain('status: "ACCEPTED"');
    expect(handler).toContain('status: "PENDING"');
    // The answered invitation leaves the waiting queue, so the card cannot be
    // accepted twice.
    expect(handler).toContain("settled.add");
  });

  it("only calls it a friendship once the issuer's signed answer arrived", () => {
    const view = code(readFileSync("src/views/FriendsView.tsx", "utf8"));
    // The friend is named from the result, but only on the ACCEPTED branch.
    expect(view).toContain('if (result.status === "ACCEPTED")');
    expect(view).toContain("${result.friend.displayName} signed back: you are friends on both devices.");
    // A pending claim is shown as doubt with a retry, never as a friend.
    expect(view).toContain("setPendingAccept(");
    expect(view).toContain("retryFriendAcceptance(");
    expect(view).toContain('data-testid="friends-accept-retry"');
  });
});

/**
 * The lobby's "invite a friend" list ranks friends by whether Movie Party can
 * reach them right now. Passing `peers` — `null` included — switches off the
 * card's own tailnet reading, so the host saw "presence unknown" for everyone
 * and had no way to tell who was reachable before sending the room link.
 */
describe("lobby invite-a-friend presence", () => {
  it("leaves the peer reading to the card so reachability is real", () => {
    const lobby = code(readFileSync("src/views/LobbyView.tsx", "utf8"));
    const tag = lobby.match(/<PartyInviteFriends[\s\S]*?\/>/)?.[0] ?? "";
    expect(tag, "the lobby must render the invite-a-friend card").not.toBe("");
    expect(tag).not.toContain("peers=");
  });

  it("still loads its own reading and keeps unknown when that read fails", () => {
    const card = code(readFileSync("src/components/mp/PartyInviteFriends.tsx", "utf8"));
    expect(card).toContain("peersProp !== undefined");
    expect(card).toContain("tailnetPeers()");
    // A failed read must not be written into the peer state: that would look like "offline".
    const catchBlock = card.match(/\.catch\(\(\) => \{[\s\S]*?\}\)/)?.[0] ?? "";
    expect(catchBlock).not.toBe("");
    expect(catchBlock).not.toContain("setLoadedPeers");
  });
});

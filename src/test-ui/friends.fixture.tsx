// Test-only IPC fixture. Never imported by the production entry point.
//
// The friend surface depends on Tailscale, a signed identity and a second
// device, so most of its states cannot be reached on one machine. This harness
// renders the real FriendsView against fixed answers so the invitation card,
// the outgoing queue and the waiting queue can be looked at at phone and
// desktop widths.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useState, type JSX } from "react";
import { FriendsView } from "../views/FriendsView";
import type {
  IncomingInvite,
  OutgoingInvite,
  SentInvite,
  StoredFriend,
} from "../backend/appRuntime";
import "../styles.css";

mockWindows("main");

const now = Date.now();

const liveInvite: SentInvite = {
  nonce: "live-link",
  link: "movieparty://friend/eyJub25jZSI6ImxpdmUtbGluayIsImRpc3BsYXlOYW1lIjoiQWJoaXNhciJ9",
  expiresAtMs: now + 24 * 60 * 60 * 1000,
  fingerprint: "MP-7K2Q-91XF-3N8B",
};

const olderOutgoing: OutgoingInvite = {
  nonce: "older-link",
  recipientPeerKey: null,
  recipientName: null,
  issuedAtMs: now - 40 * 60 * 1000,
  expiresAtMs: now + 20 * 60 * 60 * 1000,
};

const addressedOutgoing: OutgoingInvite = {
  nonce: "priya-link",
  recipientPeerKey: "priya.tailc930b7.ts.net.",
  recipientName: "Priya",
  issuedAtMs: now - 10 * 60 * 1000,
  expiresAtMs: now + 22 * 60 * 60 * 1000,
};

const waitingInvite: IncomingInvite = {
  nonce: "rohan-link",
  displayName: "Rohan",
  peerKey: "rohan.tailc930b7.ts.net.",
  fingerprint: "MP-5D9C-2W4H-88RA",
  expiresAtMs: now + 18 * 60 * 60 * 1000,
  knownState: null,
  warning: null,
};

const friends: StoredFriend[] = [
  {
    peerKey: "priya.tailc930b7.ts.net.",
    displayName: "Priya",
    ip: "100.64.0.42",
    addedAtMs: now - 3 * 24 * 60 * 60 * 1000,
    lastVerifiedAtMs: now - 60 * 60 * 1000,
    lastPath: "direct",
    lastLatencyMs: 18,
    connectionState: "MOVIE_PARTY_VERIFIED",
  },
  {
    peerKey: "sam.tailc930b7.ts.net.",
    displayName: "Sam",
    ip: "100.64.0.57",
    addedAtMs: now - 9 * 24 * 60 * 60 * 1000,
    lastVerifiedAtMs: now - 2 * 24 * 60 * 60 * 1000,
    lastPath: "peerRelay",
    lastLatencyMs: 74,
    connectionState: "TAILSCALE_JOINED",
  },
  {
    peerKey: "nadia.tailc930b7.ts.net.",
    displayName: "Nadia",
    ip: null,
    addedAtMs: now - 30 * 60 * 1000,
    lastVerifiedAtMs: null,
    lastPath: null,
    lastLatencyMs: null,
    connectionState: "INVITED",
  },
  {
    peerKey: "vik.tailc930b7.ts.net.",
    displayName: "Vik",
    ip: "100.64.0.88",
    addedAtMs: now - 14 * 24 * 60 * 60 * 1000,
    lastVerifiedAtMs: null,
    lastPath: null,
    lastLatencyMs: null,
    connectionState: "TAILSCALE_JOINED",
  },
];

const pseudoQr = `<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 21 21" shape-rendering="crispEdges"><rect width="21" height="21" fill="#fff"/><path fill="#000" d="M1 1h7v7H1zM13 1h7v7h-7zM1 13h7v7H1zM4 4h1v1H4zM16 4h1v1h-1zM4 16h1v1H4zM9 9h1v1H9zM11 9h1v1h-1zM13 11h2v2h-2zM16 13h1v1h-1zM18 16h2v2h-2zM9 13h1v1H9zM11 16h1v1h-1zM14 18h1v1h-1z"/></svg>`;

const revoked = new Set<string>();
/** Invitations the user has already answered in this page session. */
const settled = new Set<string>();

/**
 * `?empty=1` starts the screen with no saved friends, so the first-run copy
 * (a person who has never invited anyone) is reachable in the browser check.
 * It is a harness switch only; the production entry point never imports this.
 */
const startEmpty = new URLSearchParams(window.location.search).has("empty");
/** Identities accepted in this page session (empty mode starts with none). */
const added = new Set<string>();

/** The friend list as it exists right now: the seeded rows, plus anyone accepted here. */
function visibleFriends(): StoredFriend[] {
  return startEmpty ? friends.filter((row) => added.has(row.peerKey)) : friends;
}

function Fixture(): JSX.Element {
  const [friendList, setFriendList] = useState<StoredFriend[]>(startEmpty ? [] : friends);

  return (
    <FriendsView
      onBack={() => {}}
      onOpenOnboarding={() => {}}
      friends={friendList}
      onFriendsChanged={setFriendList}
      pendingInvite={null}
      onPendingInviteConsumed={() => {}}
      readiness={{
        state: "READY",
        code: null,
        ip: "100.64.0.10",
        deviceName: "abhi-macbook",
        message: "This device is on the private network.",
      }}
      onRecheckNetwork={() => {}}
    />
  );
}

mockIPC((command, payload) => {
  switch (command) {
    case "refresh_friend_states":
      return [...visibleFriends()];
    case "tailnet_peers":
      return {
        candidates: [
          {
            peerKey: "priya.tailc930b7.ts.net.",
            displayName: "Priya",
            ip: "100.64.0.42",
            online: true,
            path: "direct",
          },
        ],
        saved: visibleFriends(),
      };
    case "friendship_states": {
      // Acceptance records the identity as ACCEPTED; an unaccepted invitation
      // must stay absent rather than guessing a trust position.
      const states: [string, string][] = [
        ["priya.tailc930b7.ts.net.", "ACCEPTED"],
        ["sam.tailc930b7.ts.net.", "ACCEPTED"],
        ["nadia.tailc930b7.ts.net.", "ACCEPTED"],
        ["vik.tailc930b7.ts.net.", "BLOCKED"],
      ];
      if (friends.some((row) => row.peerKey === "rohan.tailc930b7.ts.net.")) {
        states.push(["rohan.tailc930b7.ts.net.", "ACCEPTED"]);
      }
      return states;
    }
    case "outgoing_friend_invites":
      return [liveInvite, addressedOutgoing, olderOutgoing]
        .filter((invite) => !revoked.has(invite.nonce))
        .map((invite) => ({
          nonce: invite.nonce,
          recipientPeerKey:
            invite === addressedOutgoing ? addressedOutgoing.recipientPeerKey : null,
          recipientName: invite === addressedOutgoing ? addressedOutgoing.recipientName : null,
          issuedAtMs: now - 5 * 60 * 1000,
          expiresAtMs: invite.expiresAtMs,
        }));
    case "pending_friend_invites":
      return [waitingInvite].filter((row) => !settled.has(row.nonce));
    case "friend_invite_signed": {
      const nonce = `minted-${String(Date.now())}`;
      return { ...liveInvite, nonce };
    }
    case "preview_friend_invite":
      throw new Error("MP-FRIEND-004: that invitation has expired");
    // Acceptance is answered with the real result shape: the review card either
    // resolves into the list (ACCEPTED) or becomes the honest pending card, and
    // `?pending=1` is how the unanswered case is rendered for a visual check.
    case "accept_friend_invitation": {
      const args = payload as { nonce?: string } | undefined;
      if (args?.nonce != null) settled.add(args.nonce);
      const accepted: StoredFriend = {
        peerKey: "rohan.tailc930b7.ts.net.",
        displayName: "Rohan",
        ip: null,
        addedAtMs: Date.now(),
        lastVerifiedAtMs: null,
        lastPath: null,
        lastLatencyMs: null,
        connectionState: "INVITED",
      };
      if (!friends.some((row) => row.peerKey === accepted.peerKey)) {
        friends.push(accepted);
      }
      // `?pending=1` renders the honest "signed, sent, unanswered" state the
      // real command reports when the issuer's device cannot be reached.
      if (window.location.search.includes("pending=1")) {
        return {
          friend: accepted,
          status: "PENDING",
          detail: "MP-FRIEND-015 the sender's device could not be reached",
          nonce: args?.nonce ?? "rohan-link",
        };
      }
      added.add(accepted.peerKey);
      return { friend: accepted, status: "ACCEPTED", detail: null, nonce: args?.nonce ?? "rohan-link" };
    }
    case "retry_friend_acceptance": {
      const args = payload as { nonce?: string } | undefined;
      return {
        friend: friends.find((row) => row.peerKey === "rohan.tailc930b7.ts.net.") ?? friends[0],
        status: "PENDING",
        detail: "MP-FRIEND-015 the sender's device could not be reached",
        nonce: args?.nonce ?? "rohan-link",
      };
    }
    case "decline_friend_invitation": {
      const args = payload as { nonce?: string } | undefined;
      if (args?.nonce != null) settled.add(args.nonce);
      return null;
    }
    case "revoke_friend_invite": {
      const args = payload as { nonce?: string } | undefined;
      if (args?.nonce != null) revoked.add(args.nonce);
      return null;
    }
    case "invite_qr_svg":
      return pseudoQr;
    default:
      return null;
  }
});

const rootElement = document.getElementById("root");
if (rootElement) createRoot(rootElement).render(<MotionProvider><Fixture /></MotionProvider>);

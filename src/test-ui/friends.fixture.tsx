// Test-only IPC fixture. Never imported by the production entry point.
//
// The friend surface depends on Tailscale, a signed identity and a second
// device, so most of its states cannot be reached on one machine. This harness
// renders the real FriendsView against fixed answers so the invitation card,
// the outgoing queue and the waiting queue can be looked at at phone and
// desktop widths.
import { createRoot } from "react-dom/client";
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

function Fixture(): JSX.Element {
  const [friendList, setFriendList] = useState<StoredFriend[]>(friends);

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
      return friends;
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
        saved: friends,
      };
    case "friendship_states":
      return [
        ["priya.tailc930b7.ts.net.", "ACCEPTED"],
        ["sam.tailc930b7.ts.net.", "ACCEPTED"],
        ["nadia.tailc930b7.ts.net.", "ACCEPTED"],
        ["vik.tailc930b7.ts.net.", "BLOCKED"],
      ];
    case "outgoing_friend_invites":
      return [liveInvite, addressedOutgoing, olderOutgoing]
        .filter((invite) => !revoked.has(invite.nonce))
        .map((invite) => ({
          nonce: invite.nonce,
          recipientPeerKey:
            invite === addressedOutgoing ? addressedOutgoing.recipientPeerKey : null,
          recipientName:
            invite === addressedOutgoing ? addressedOutgoing.recipientName : null,
          issuedAtMs: now - 5 * 60 * 1000,
          expiresAtMs: invite.expiresAtMs,
        }));
    case "pending_friend_invites":
      return [waitingInvite];
    case "friend_invite_signed": {
      const nonce = `minted-${String(Date.now())}`;
      return { ...liveInvite, nonce };
    }
    case "preview_friend_invite":
      throw new Error("MP-FRIEND-004: that invitation has expired");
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
if (rootElement) createRoot(rootElement).render(<Fixture />);

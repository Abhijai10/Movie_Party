import { useCallback, useEffect, useState } from "react";
import {
  ArrowLeft,
  Check,
  ChevronRight,
  Clock,
  ExternalLink,
  Link2Off,
  Loader2,
  Pencil,
  Plus,
  RefreshCw,
  ShieldOff,
  Trash2,
  UserPlus,
  Users,
  Wifi,
  WifiOff,
  X,
} from "lucide-react";
import { InviteCard } from "../components/mp/InviteCard";
import {
  acceptFriendInvitation,
  blockFriend,
  candidateOnlineFor,
  declineFriendInvitation,
  friendErrorCopy,
  outgoingFriendInvites,
  pendingFriendInvites,
  requestSignedFriendInvite,
  retryFriendAcceptance,
  revokeFriendInvite,
  friendStatusCopy,
  friendStatusFor,
  friendTrustStates,
  openTailscaleSetup,
  previewFriendInvite,
  refreshFriendStates,
  removeFriend,
  removeFriendTrust,
  renameFriend,
  tailnetPeers,
  unblockFriend,
  verifyFriend,
  type OutgoingInvite,
  type SentInvite,
  type FriendshipState,
  type IncomingInvite,
  type StoredFriend,
  type TailnetPeersView,
  type TailscaleReadiness,
} from "../backend/appRuntime";
import {
  FRIENDSHIP_LABELS,
  blockWarning,
  fingerprintHelp,
  inviteExpiryCopy,
  invitePrompt,
  removalWarning,
} from "../invites/friendship";
import { friendSections, networkSummaryCopy } from "../invites/friendSections";

export const NETWORK_HELP_URL = "https://tailscale.com/download";
export const NETWORK_SHARING_URL = "https://tailscale.com/kb/1084/sharing";

/**
 * Friends — the trust surface, kept separate from reachability:
 *
 *   This device issues a signed invitation (its own identity, its fingerprint,
 *   an expiry, and a nonce that can be spent exactly once — never an auth key,
 *   a password or a Tailscale credential).
 *   → the other person opens it on their device and *decides*; a link arriving
 *     from the OS is shown for review and commits nothing until they accept.
 *   → acceptance binds their device identity and records ACCEPTED here.
 *   → Tailscale reachability is a different question, answered by the guided
 *     setup wizard (Batch 9), and a `tailscale ping` only ever proves the tunnel.
 *   → "Connected" belongs to the wizard alone, and only after a real Movie Party
 *     transport handshake for that device id.
 *
 * Removal and blocking are recorded as positions on the identity, not as deleted
 * rows, so a revoked friendship cannot be re-created by the link that started it.
 *
 * Presentation follows the "Quiet Invitation" direction (see `src/styles.css`):
 * the invitation is a paper note with one clear action, and everything that is
 * still unanswered is said in the same plain voice.
 */
type FriendsViewProps = {
  onBack: () => void;
  /** Batch 9: open the guided friend + Tailscale setup wizard. */
  onOpenOnboarding?: () => void;
  friends: StoredFriend[];
  onFriendsChanged: (friends: StoredFriend[]) => void;
  /**
   * A friend invitation that arrived via deep link. Shown for a decision on
   * mount — never accepted by arriving.
   */
  pendingInvite: string | null;
  onPendingInviteConsumed: () => void;
  /** Live private-network reading. `null` means "checking", not "broken". */
  readiness?: TailscaleReadiness | null;
  /** Re-read the private network after the user acts outside the app. */
  onRecheckNetwork?: () => void;
};

export function FriendsView({
  onBack,
  onOpenOnboarding,
  friends,
  onFriendsChanged,
  pendingInvite,
  onPendingInviteConsumed,
  readiness = null,
  onRecheckNetwork,
}: FriendsViewProps) {
  const [troubleshooting, setTroubleshooting] = useState(false);
  const [invite, setInvite] = useState<SentInvite | null>(null);
  const [inviteError, setInviteError] = useState<string | null>(null);
  /** Links we issued that nobody has accepted yet (state "created", not "delivered"). */
  const [outgoing, setOutgoing] = useState<OutgoingInvite[]>([]);
  /** Invitations addressed to this device that still await a decision, from storage. */
  const [waiting, setWaiting] = useState<IncomingInvite[]>([]);
  /** After a revoke the old card is replaced on purpose, not silently reissued. */
  const [revoked, setRevoked] = useState(false);
  const [revoking, setRevoking] = useState<string | null>(null);
  const [pasteValue, setPasteValue] = useState("");
  const [pasteError, setPasteError] = useState<string | null>(null);
  /**
   * An invitation that has been read but not answered. Nothing is written to the
   * friend list until the user decides, so a link arriving from the OS is an
   * offer to look at rather than an instruction to trust.
   */
  const [incoming, setIncoming] = useState<IncomingInvite | null>(null);
  /** Which row is showing its "are you sure" step. Only destructive actions use it. */
  const [confirming, setConfirming] = useState<{
    peerKey: string;
    action: "remove" | "block";
  } | null>(null);
  const [notice, setNotice] = useState<string | null>(null);
  /**
   * An acceptance we signed and sent whose answer never came back. Kept apart
   * from `notice` because it is not finished business: the card stays until the
   * issuer's signed acknowledgement arrives or the user gives up on that link.
   */
  const [pendingAccept, setPendingAccept] = useState<{
    nonce: string;
    displayName: string;
    reason: string;
  } | null>(null);
  const [busyKey, setBusyKey] = useState<string | null>(null);
  const [busyAction, setBusyAction] = useState<
    "verify" | "remove" | "rename" | "add" | "decide" | null
  >(null);
  const [renamingKey, setRenamingKey] = useState<string | null>(null);
  const [renameValue, setRenameValue] = useState("");
  const [actionError, setActionError] = useState<string | null>(null);
  /**
   * Live tailnet reading (F22). Every render used to pass a hard-coded
   * `undefined` as the online hint, so a joined friend could never be shown
   * Online — the state was unreachable and the peer table was never read.
   */
  const [peers, setPeers] = useState<TailnetPeersView | null>(null);
  /**
   * Trust positions keyed by peer address. Kept apart from `peers` on purpose:
   * one is what Movie Party believes about a device identity, the other is what
   * the tunnel reports about it right now.
   */
  const [trust, setTrust] = useState<Record<string, FriendshipState>>({});

  const refresh = useCallback(async () => {
    try {
      // refresh_friend_states promotes INVITED friends whose device has
      // since joined the tailnet (TAILSCALE_JOINED) and never demotes a
      // verified friend — the observation step of the friend flow.
      onFriendsChanged(await refreshFriendStates());
    } catch {
      // list_friends never throws in Rust — keep the last known list.
    }
    // Read the live tailnet status alongside the persisted states. A null
    // view is honest "unknown" and renders as Offline, never as Online.
    try {
      setPeers(await tailnetPeers());
    } catch {
      setPeers(null);
    }
    try {
      setTrust(await friendTrustStates());
    } catch {
      // Unknown, not "no one is trusted": a failed read must not look like a
      // revocation on screen.
      setTrust({});
    }
    // The queue comes from storage, so it survives a restart and does not depend
    // on the link still being in a chat.
    try {
      setOutgoing(await outgoingFriendInvites());
    } catch {
      setOutgoing([]);
    }
    try {
      setWaiting(await pendingFriendInvites());
    } catch {
      setWaiting([]);
    }
  }, [onFriendsChanged]);

  useEffect(() => {
    void refresh();
  }, [refresh]);

  // Retry when the network or the window comes back: the pending queue and the
  // tailnet reading are re-read instead of leaving a stale "offline" on screen.
  useEffect(() => {
    const retry = () => {
      if (document.visibilityState === "hidden") return;
      void refresh();
    };
    window.addEventListener("online", retry);
    document.addEventListener("visibilitychange", retry);
    return () => {
      window.removeEventListener("online", retry);
      document.removeEventListener("visibilitychange", retry);
    };
  }, [refresh]);

  useEffect(() => {
    if (revoked) return;
    if (invite != null || inviteError != null) return;
    let cancelled = false;
    void requestSignedFriendInvite().then(
      (link) => {
        if (!cancelled) setInvite(link);
      },
      (error: unknown) => {
        if (!cancelled) {
          setInviteError(friendErrorCopy(error, "Movie Party couldn't create your friend link."));
        }
      },
    );
    return () => {
      cancelled = true;
    };
  }, [invite, inviteError, revoked]);

  /**
   * Read an invitation. Deliberately not a commit: the confirmation card is what
   * the user answers, and closing this view leaves no friendship behind.
   */
  /** Hard removal of the record, offered only for an identity already removed. */
  const doPurge = async (peerKey: string, name: string) => {
    setActionError(null);
    setBusyKey(peerKey);
    setBusyAction("remove");
    try {
      await removeFriend(peerKey);
      setIncoming(null);
      await refresh();
      setNotice(`${name}'s record was deleted from this device.`);
    } catch (error) {
      setActionError(friendErrorCopy(error, "Movie Party couldn't delete that record."));
    } finally {
      setBusyKey(null);
      setBusyAction(null);
    }
  };

  const previewInvite = useCallback(async (raw: string) => {
    const value = raw.trim();
    if (!value) {
      setPasteError("Paste a friend invitation link.");
      return false;
    }
    // A shape check only. The signature, expiry, recipient and one-time nonce
    // are the Rust verifier's job; the screen must not pre-empt it with its own
    // parser, which is how the previous build ended up rejecting the signed
    // links it now issues.
    if (!value.toLowerCase().startsWith("movieparty://friend/")) {
      setPasteError("Friend invitations start with movieparty://friend/.");
      return false;
    }
    setPasteError(null);
    setBusyAction("add");
    try {
      setIncoming(await previewFriendInvite(value));
      setPasteValue("");
      return true;
    } catch (error) {
      setPasteError(friendErrorCopy(error, "Movie Party couldn't read that invitation."));
      return false;
    } finally {
      setBusyAction(null);
    }
  }, []);

  const decide = useCallback(
    async (accept: boolean) => {
      if (!incoming) return;
      setBusyAction("decide");
      setPasteError(null);
      try {
        if (accept) {
          const result = await acceptFriendInvitation(incoming.nonce);
          if (result.status === "ACCEPTED") {
            setPendingAccept(null);
            setNotice(
              `${result.friend.displayName} signed back: you are friends on both devices. Verify the tunnel before hosting together.`,
            );
          } else {
            // The claim went out; no signed answer came back. Saying "friends"
            // here would be a local claim dressed up as a mutual one.
            setPendingAccept({
              nonce: result.nonce,
              displayName: result.friend.displayName,
              reason: friendErrorCopy(
                result.detail ?? "",
                "Their device hasn't confirmed yet. Your acceptance is signed and ready to send again.",
              ),
            });
            setNotice(null);
          }
        } else {
          await declineFriendInvitation(incoming.nonce);
          setNotice("Invitation declined. Nothing was added.");
          setPendingAccept(null);
        }
        setIncoming(null);
        await refresh();
      } catch (error) {
        setPasteError(friendErrorCopy(error, "That decision didn't go through."));
        setIncoming(null);
      } finally {
        setBusyAction(null);
      }
    },
    [incoming, refresh],
  );

  /**
   * Send the same signed acceptance again. The nonce and the signature are
   * unchanged, so the issuer treats a second delivery as the same claim: it
   * cannot open a second friendship or replace the first answer.
   */
  const retryAccept = useCallback(async () => {
    if (!pendingAccept) return;
    setBusyAction("decide");
    setActionError(null);
    try {
      const result = await retryFriendAcceptance(pendingAccept.nonce);
      if (result.status === "ACCEPTED") {
        setNotice(
          `${result.friend.displayName} signed back: you are friends on both devices. Verify the tunnel before hosting together.`,
        );
        setPendingAccept(null);
      } else {
        setPendingAccept({
          nonce: result.nonce,
          displayName: result.friend.displayName,
          reason: friendErrorCopy(
            result.detail ?? "",
            "Still no answer. Their device may be off or outside your Tailscale network.",
          ),
        });
      }
      await refresh();
    } catch (error) {
      setActionError(friendErrorCopy(error, "Movie Party couldn't send that acceptance again."));
    } finally {
      setBusyAction(null);
    }
  }, [pendingAccept, refresh]);

  /**
   * Withdraw an invitation link. This closes our own record; the copy already in
   * someone's chat is out of reach without a server, and the copy says so rather
   * than promising a recall Movie Party cannot perform.
   */
  const doRevoke = async (nonce: string) => {
    setActionError(null);
    setRevoking(nonce);
    try {
      await revokeFriendInvite(nonce);
      if (invite?.nonce === nonce) {
        setInvite(null);
        setRevoked(true);
      }
      setNotice(
        "Link revoked. It can no longer be accepted. A copy somebody already has cannot be pulled back from their chat.",
      );
      await refresh();
    } catch (error) {
      setActionError(friendErrorCopy(error, "Movie Party couldn't revoke that link."));
    } finally {
      setRevoking(null);
    }
  };

  const newLink = () => {
    setRevoked(false);
    setInvite(null);
    setInviteError(null);
  };

  // A deep-link invite (QR scan / link open) is shown for a decision, never
  // accepted on arrival.
  useEffect(() => {
    if (pendingInvite == null) return;
    void (async () => {
      await previewInvite(pendingInvite);
      onPendingInviteConsumed();
    })();
  }, [pendingInvite, previewInvite, onPendingInviteConsumed]);

  const doVerify = async (peerKey: string) => {
    setActionError(null);
    setNotice(null);
    setBusyKey(peerKey);
    setBusyAction("verify");
    try {
      const { probe } = await verifyFriend(peerKey);
      await refresh();
      if (probe.reachable) {
        setNotice(
          "The tunnel answered in this direction. Whether they can reach you depends on how the device is shared — the guided setup names the direction.",
        );
      } else {
        setActionError(
          friendErrorCopy(probe.message, "The connection check didn't get an answer."),
        );
      }
    } catch (error) {
      setActionError(friendErrorCopy(error, "The connection check failed."));
    } finally {
      setBusyKey(null);
      setBusyAction(null);
    }
  };

  /**
   * Removal and blocking are recorded as positions on the device identity, not as
   * deletions, so a link that is already in circulation cannot quietly undo them.
   * Neither touches Tailscale membership, and the copy says so.
   */
  const doTrustAction = async (
    peerKey: string,
    name: string,
    action: "remove" | "block" | "unblock",
  ) => {
    setActionError(null);
    setNotice(null);
    setBusyKey(peerKey);
    setBusyAction(action === "unblock" ? null : "remove");
    try {
      if (action === "remove") {
        await removeFriendTrust(peerKey);
        setNotice(removalWarning(name));
      } else if (action === "block") {
        await blockFriend(peerKey);
        setNotice(blockWarning(name));
      } else {
        await unblockFriend(peerKey);
        setNotice(`${name} is unblocked. They will need to invite you again.`);
      }
      setConfirming(null);
      await refresh();
    } catch (error) {
      setActionError(friendErrorCopy(error, "Movie Party couldn't record that change."));
    } finally {
      setBusyKey(null);
      setBusyAction(null);
    }
  };

  const saveRename = async (peerKey: string) => {
    setActionError(null);
    setBusyKey(peerKey);
    setBusyAction("rename");
    try {
      await renameFriend(peerKey, renameValue.trim());
      setRenamingKey(null);
      await refresh();
    } catch (error) {
      setActionError(friendErrorCopy(error, "Movie Party couldn't rename that friend."));
    } finally {
      setBusyKey(null);
      setBusyAction(null);
    }
  };

  const sections = friendSections(friends, peers, trust);
  const network = networkSummaryCopy(readiness?.state ?? null);
  const orderedEntries = sections.flatMap((section) => [
    { kind: "header" as const, section },
    ...section.friends.map((friend) => ({ kind: "friend" as const, friend })),
  ]);

  return (
    <div className="qi-screen" data-testid="friends-screen">
      <div className="qi-shell">
        <header className="qi-topbar">
          <div className="qi-topbar__left">
            <button
              type="button"
              onClick={onBack}
              className="qi-back"
              data-testid="friends-back-btn"
            >
              <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Back
            </button>
            <span className="qi-brand">Friends</span>
          </div>
          <div className="qi-inline">
            <span className="qi-net" data-tone={network.tone}>
              <span className="qi-net__dot" aria-hidden="true" />
              {network.label}
            </span>
          </div>
        </header>

        <main className="flex-1">
          <section className="qi-hero" data-testid="friends-grid" aria-labelledby="friends-title">
            <div className="flex min-w-0 flex-col gap-5">
              <div className="qi-note">
                <p className="qi-eyebrow">Invite a friend</p>
                <h1 id="friends-title" className="qi-title">
                  One link, then the lights go down.
                </h1>
                <p className="qi-lead">
                  The friend link expires on its own. Both devices need Movie Party and a working
                  Tailscale connection. No rented server is needed.
                </p>
                <ul className="qi-promises">
                  <li>
                    <Check className="w-4 h-4" strokeWidth={1.8} />
                    Signed by your device
                  </li>
                  <li>
                    <Clock className="w-4 h-4" strokeWidth={1.8} />
                    Expires without a reminder
                  </li>
                  <li>
                    <Link2Off className="w-4 h-4" strokeWidth={1.8} />
                    Revoke any time before acceptance
                  </li>
                </ul>
                <hr className="qi-tear" />

                {invite != null ? (
                  <div className="min-w-0" data-testid="friends-invite-block">
                    <InviteCard
                      tone="paper"
                      inviteCode={invite.link}
                      title="Your signed invitation"
                      qrHint="Scan to accept"
                    />
                    <p className="qi-fine">
                      {fingerprintHelp(invite.fingerprint)} It holds no network key, no password and
                      no Tailscale credential. Movie Party cannot see whether your messaging app
                      delivered it: it becomes a friendship only when they accept it on their own
                      device, and one link can only be accepted once.{" "}
                      {inviteExpiryCopy(invite.expiresAtMs, Date.now())}
                    </p>
                    <div className="qi-inline mt-4">
                      <span
                        className="qi-chip"
                        data-testid="friends-my-fingerprint"
                        title="This device's public identity fingerprint"
                      >
                        Your fingerprint: {invite.fingerprint}
                      </span>
                      <button
                        type="button"
                        className="qi-btn qi-btn--danger"
                        disabled={revoking === invite.nonce}
                        onClick={() => {
                          void doRevoke(invite.nonce);
                        }}
                        data-testid="friends-revoke-link"
                      >
                        {revoking === invite.nonce ? (
                          <Loader2 className="w-3.5 h-3.5 animate-spin" />
                        ) : (
                          <Link2Off className="w-3.5 h-3.5" />
                        )}
                        {revoking === invite.nonce ? "Revoking…" : "Revoke this link"}
                      </button>
                    </div>
                  </div>
                ) : revoked ? (
                  <div data-testid="friends-link-revoked">
                    <p className="qi-text">
                      That link is revoked and can no longer be accepted. Create a new one to invite
                      someone.
                    </p>
                    <div className="mt-4">
                      <button
                        type="button"
                        className="qi-cta"
                        onClick={newLink}
                        data-testid="friends-new-link"
                      >
                        <Plus className="w-4 h-4" /> Create a new link
                      </button>
                    </div>
                  </div>
                ) : inviteError != null ? (
                  <div data-testid="friends-invite-error">
                    <p role="alert" className="qi-alert qi-flush">
                      {inviteError}
                    </p>
                    <p className="qi-fine">Nothing was shared. Your identity is untouched.</p>
                  </div>
                ) : (
                  <p
                    className="qi-text qi-flush"
                    role="status"
                    data-testid="friends-invite-loading"
                  >
                    Sealing your invitation…
                  </p>
                )}
              </div>

              {notice != null ? (
                <p role="status" className="qi-ok-line qi-flush" data-testid="friends-notice">
                  {notice}
                </p>
              ) : null}
              {actionError != null ? (
                <p role="alert" className="qi-alert qi-flush" data-testid="friends-action-error">
                  {actionError}
                </p>
              ) : null}
              {pendingAccept != null ? (
                <div
                  className="qi-card"
                  role="status"
                  data-testid="friends-awaiting-confirmation"
                >
                  <span className="qi-card__title">
                    <Loader2 className="w-3.5 h-3.5 shrink-0" /> Waiting for{" "}
                    {pendingAccept.displayName} to confirm
                  </span>
                  <p className="qi-text qi-flush">
                    Your acceptance is signed and was sent, but their device hasn&rsquo;t answered
                    yet. This is not a friendship on both sides until their signed reply arrives,
                    so Movie Party claims nothing in the meantime.
                  </p>
                  <p className="qi-fine">{pendingAccept.reason}</p>
                  <div className="qi-stack__row">
                    <button
                      type="button"
                      className="qi-btn"
                      disabled={busyAction === "decide"}
                      onClick={() => void retryAccept()}
                      data-testid="friends-accept-retry"
                    >
                      {busyAction === "decide" ? (
                        <Loader2 className="w-3 h-3 animate-spin" />
                      ) : (
                        <RefreshCw className="w-3 h-3" />
                      )}
                      Retry now
                    </button>
                    <button
                      type="button"
                      className="qi-btn qi-btn--quiet"
                      onClick={() => {
                        setTroubleshooting(true);
                      }}
                      data-testid="friends-accept-tailscale"
                    >
                      <Wifi className="w-3 h-3" /> Check Tailscale sharing
                    </button>
                  </div>
                </div>
              ) : null}

              <div className="qi-queues">
                {outgoing.filter((row) => row.nonce !== invite?.nonce).length > 0 ? (
                  <div className="qi-card" data-testid="friends-issued-list">
                    <span className="qi-card__title">
                      <Link2Off className="w-3.5 h-3.5 shrink-0" /> Links waiting for an answer
                    </span>
                    <p className="qi-fine">
                      &ldquo;Created&rdquo; only means the link exists on this device. Nothing here
                      says it reached anyone.
                    </p>
                    <ul className="qi-stack">
                      {outgoing
                        .filter((row) => row.nonce !== invite?.nonce)
                        .map((row) => (
                          <li key={row.nonce}>
                            <div className="qi-stack__row">
                              <div className="min-w-0">
                                <p className="qi-strong truncate">
                                  {row.recipientName ?? "Not addressed to one device"}
                                </p>
                                <p className="qi-fine">
                                  {inviteExpiryCopy(row.expiresAtMs, Date.now())}
                                </p>
                              </div>
                              <button
                                type="button"
                                disabled={revoking === row.nonce}
                                onClick={() => {
                                  void doRevoke(row.nonce);
                                }}
                                className="qi-btn qi-btn--danger"
                                data-testid={`friends-revoke-${row.nonce}`}
                              >
                                {revoking === row.nonce ? (
                                  <Loader2 className="w-3 h-3 animate-spin" />
                                ) : (
                                  <Link2Off className="w-3 h-3" />
                                )}
                                Revoke
                              </button>
                            </div>
                          </li>
                        ))}
                    </ul>
                  </div>
                ) : null}

                {waiting.length > 0 ? (
                  <div className="qi-card" data-testid="friends-waiting-list">
                    <span className="qi-card__title">
                      <UserPlus className="w-3.5 h-3.5 shrink-0" /> Waiting for your decision
                    </span>
                    <p className="qi-fine">
                      Saved on this device, so they survive going offline or restarting. Nothing is
                      added until you review one and accept.
                    </p>
                    <ul className="qi-stack">
                      {waiting.map((row) => (
                        <li key={row.nonce}>
                          <div className="qi-stack__row">
                            <div className="min-w-0">
                              <p className="qi-strong truncate">{row.displayName || "A device"}</p>
                              <p className="qi-mono break-all">{row.fingerprint}</p>
                              <p className="qi-fine">
                                {inviteExpiryCopy(row.expiresAtMs, Date.now())}
                              </p>
                            </div>
                            <button
                              type="button"
                              onClick={() => {
                                setIncoming(row);
                              }}
                              className="qi-btn"
                              data-testid={`friends-waiting-review-${row.nonce}`}
                            >
                              Review
                              <ChevronRight className="w-3.5 h-3.5" />
                            </button>
                          </div>
                        </li>
                      ))}
                    </ul>
                  </div>
                ) : null}

                <div className="qi-card qi-card--sunk" data-testid="friends-add-from-link">
                  <span className="qi-card__title">
                    <UserPlus className="w-3.5 h-3.5 shrink-0" /> Have a friend&apos;s link?
                  </span>
                  <div className="mt-3 flex flex-wrap gap-2.5">
                    <input
                      value={pasteValue}
                      onChange={(event) => {
                        setPasteValue(event.target.value);
                      }}
                      placeholder="Paste movieparty://friend/…"
                      aria-label="Friend invitation link"
                      data-testid="friends-paste-input"
                      className={`mp-input font-mono-mp min-w-0 flex-1${
                        pasteValue.trim().length > 0 ? " mp-input--filled" : ""
                      }`}
                    />
                    <button
                      type="button"
                      onClick={() => {
                        void previewInvite(pasteValue);
                      }}
                      disabled={busyAction === "add" || pasteValue.trim().length === 0}
                      className="qi-cta"
                      data-testid="friends-paste-add-btn"
                    >
                      {busyAction === "add" ? (
                        <Loader2 className="w-4 h-4 animate-spin" />
                      ) : (
                        <Plus className="w-4 h-4" />
                      )}
                      {busyAction === "add" ? "Reading…" : "Review"}
                    </button>
                  </div>
                  {pasteError != null ? (
                    <p role="alert" className="qi-alert" data-testid="friends-paste-error">
                      {pasteError}
                    </p>
                  ) : null}
                </div>

                {/*
                  An invitation the user has read but not answered. This card is the
                  only way in: no code path reaches acceptFriendInvitation without
                  the user pressing Accept here, which is what the previous version
                  of this screen did not have.
                */}
                {incoming != null ? (
                  <div
                    className="qi-card"
                    role="dialog"
                    aria-label="Friend invitation"
                    data-testid="friends-invite-review"
                  >
                    <span className="qi-card__title">
                      <UserPlus className="w-3.5 h-3.5 shrink-0" /> Invitation to review
                    </span>
                    <p className="qi-h3">{invitePrompt(incoming)}</p>
                    <dl className="mt-3 grid gap-1.5">
                      <div className="flex flex-wrap items-baseline gap-2">
                        <dt className="qi-card__count">Identity</dt>
                        <dd className="qi-mono break-all">{incoming.fingerprint}</dd>
                      </div>
                    </dl>
                    <p className="qi-fine">{fingerprintHelp(incoming.fingerprint)}</p>
                    <p className="qi-fine">{inviteExpiryCopy(incoming.expiresAtMs, Date.now())}</p>
                    {incoming.knownState === "BLOCKED" || incoming.knownState === "REMOVED" ? (
                      <p role="alert" className="qi-alert">
                        {incoming.warning}
                      </p>
                    ) : null}
                    <div className="mt-4 flex flex-wrap gap-2.5">
                      <button
                        type="button"
                        className="qi-cta"
                        disabled={busyAction === "decide"}
                        onClick={() => {
                          void decide(true);
                        }}
                        data-testid="friends-invite-accept"
                      >
                        {busyAction === "decide" ? (
                          <Loader2 className="w-4 h-4 animate-spin" />
                        ) : (
                          <Check className="w-4 h-4" />
                        )}
                        {busyAction === "decide" ? "Confirming…" : "Accept invitation"}
                      </button>
                      <button
                        type="button"
                        className="qi-btn qi-btn--danger"
                        disabled={busyAction === "decide"}
                        onClick={() => {
                          void decide(false);
                        }}
                        data-testid="friends-invite-decline"
                      >
                        <X className="w-3.5 h-3.5" /> Decline
                      </button>
                    </div>
                  </div>
                ) : null}
              </div>
            </div>

            <aside className="qi-card" data-testid="friends-list-card">
              <div className="qi-card__head">
                <span className="qi-card__title">
                  <Users className="w-3.5 h-3.5" /> Your friends
                </span>
                <span className="qi-card__count">{String(friends.length)} saved</span>
              </div>

              <div className="qi-card qi-card--sunk mt-4" data-testid="friends-network-card">
                <div className="qi-net-row">
                  <span
                    className="qi-net-name"
                    data-tone={network.tone}
                    data-testid="friends-network-label"
                  >
                    {network.tone === "ready" ? (
                      <Wifi className="w-4 h-4" />
                    ) : network.tone === "off" ? (
                      <WifiOff className="w-4 h-4" />
                    ) : (
                      <RefreshCw className="w-4 h-4 animate-spin" />
                    )}
                    {network.label}
                  </span>
                  {onRecheckNetwork ? (
                    <button
                      type="button"
                      onClick={onRecheckNetwork}
                      className="qi-linkbtn"
                      data-testid="friends-network-recheck"
                    >
                      Check again
                    </button>
                  ) : null}
                </div>
                <p className="qi-fine" data-testid="friends-network-detail">
                  {network.detail}
                </p>
                <button
                  type="button"
                  onClick={() => {
                    setTroubleshooting((open) => !open);
                  }}
                  aria-expanded={troubleshooting}
                  className="qi-linkbtn"
                  data-testid="friends-network-troubleshoot"
                >
                  {troubleshooting ? "Hide network details" : "Troubleshooting"}
                  <ChevronRight
                    className={`w-3 h-3 transition-transform ${troubleshooting ? "rotate-90" : ""}`}
                  />
                </button>
                {troubleshooting ? (
                  <div className="qi-details" data-testid="friends-network-details">
                    <p>
                      Status: <span className="qi-mono">{readiness?.state ?? "reading"}</span>
                    </p>
                    <p>
                      This device: <span className="qi-mono">{readiness?.deviceName ?? "—"}</span>
                    </p>
                    <p>
                      Address: <span className="qi-mono">{readiness?.ip ?? "—"}</span>
                    </p>
                    {readiness?.message ? <p>{readiness.message}</p> : null}
                    <div className="qi-details__links">
                      {onRecheckNetwork ? (
                        <button
                          type="button"
                          onClick={onRecheckNetwork}
                          className="qi-linkbtn"
                          data-testid="friends-network-details-recheck"
                        >
                          Recheck now
                        </button>
                      ) : null}
                      <button
                        type="button"
                        onClick={() => {
                          void openTailscaleSetup("OPEN_APP");
                        }}
                        className="qi-linkbtn"
                        data-testid="friends-network-open-app"
                      >
                        Open network app
                      </button>
                      <a
                        href={NETWORK_HELP_URL}
                        target="_blank"
                        rel="noreferrer"
                        className="qi-linkbtn gap-1"
                        data-testid="friends-network-help-link"
                      >
                        Install on this device <ExternalLink className="w-3 h-3" />
                      </a>
                      <a
                        href={NETWORK_SHARING_URL}
                        target="_blank"
                        rel="noreferrer"
                        className="qi-linkbtn gap-1"
                        data-testid="friends-network-sharing-link"
                      >
                        Share this device <ExternalLink className="w-3 h-3" />
                      </a>
                    </div>
                  </div>
                ) : null}
              </div>

              {friends.length === 0 ? (
                <div className="qi-empty" data-testid="friends-empty">
                  <p className="qi-text qi-flush">No friends yet. One link is all it takes:</p>
                  <ol className="qi-steps">
                    <li>Your invitation above is ready — copy it or show the QR.</li>
                    <li>Send it to them in any chat app and ask them to open it.</li>
                    <li>
                      They review and approve it on their device. Movie Party sets up the private
                      connection once, then they appear here.
                    </li>
                  </ol>
                </div>
              ) : (
                <ul className="qi-scroll mt-4 space-y-2">
                  {orderedEntries.map((entry) => {
                    if (entry.kind === "header") {
                      return (
                        <li
                          key={`section-${entry.section.id}`}
                          className="list-none pt-2"
                          data-testid={`friends-section-${entry.section.id}`}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="qi-card__title">{entry.section.title}</span>
                            <span className="qi-card__count">
                              {String(entry.section.friends.length)}
                            </span>
                          </div>
                          <p className="qi-fine">{entry.section.hint}</p>
                        </li>
                      );
                    }
                    const friend = entry.friend;
                    const status = friendStatusFor(friend, candidateOnlineFor(friend, peers));
                    const renaming = renamingKey === friend.peerKey;
                    const busy = busyKey === friend.peerKey;
                    return (
                      <li
                        key={friend.peerKey}
                        className="qi-friend"
                        data-testid={`friend-row-${friend.peerKey}`}
                      >
                        {renaming ? (
                          <div className="flex flex-wrap items-center gap-2">
                            <input
                              value={renameValue}
                              onChange={(event) => {
                                setRenameValue(event.target.value);
                              }}
                              aria-label="Friend name"
                              data-testid={`friend-rename-input-${friend.peerKey}`}
                              className="mp-input font-mono-mp min-w-0 flex-1"
                            />
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => {
                                void saveRename(friend.peerKey);
                              }}
                              className="qi-btn"
                              data-testid={`friend-rename-save-${friend.peerKey}`}
                            >
                              {busy && busyAction === "rename" ? (
                                <Loader2 className="w-3 h-3 animate-spin" />
                              ) : (
                                <Check className="w-3 h-3" />
                              )}
                              Save
                            </button>
                            <button
                              type="button"
                              onClick={() => {
                                setRenamingKey(null);
                              }}
                              className="qi-btn"
                              data-testid={`friend-rename-cancel-${friend.peerKey}`}
                            >
                              <X className="w-3 h-3" /> Cancel
                            </button>
                          </div>
                        ) : (
                          <div className="min-w-0">
                            <div className="flex flex-wrap items-center justify-between gap-2">
                              <div className="flex min-w-0 items-center gap-1">
                                <p className="qi-friend__name">{friend.displayName}</p>
                                <button
                                  type="button"
                                  onClick={() => {
                                    setRenamingKey(friend.peerKey);
                                    setRenameValue(friend.displayName);
                                  }}
                                  title="Edit name"
                                  aria-label={`Rename ${friend.displayName}`}
                                  className="qi-icon-btn"
                                  data-testid={`friend-rename-btn-${friend.peerKey}`}
                                >
                                  <Pencil className="w-3.5 h-3.5" />
                                </button>
                              </div>
                              <div className="qi-friend__actions">
                                <button
                                  type="button"
                                  disabled={busy}
                                  onClick={() => {
                                    void doVerify(friend.peerKey);
                                  }}
                                  title="Verify the real tunnel connection"
                                  className="qi-btn"
                                  data-testid={`friend-verify-btn-${friend.peerKey}`}
                                >
                                  {busy && busyAction === "verify" ? (
                                    <Loader2 className="w-3 h-3 animate-spin" />
                                  ) : (
                                    <RefreshCw className="w-3 h-3" />
                                  )}
                                  {busy && busyAction === "verify"
                                    ? "Pinging"
                                    : status === "MOVIE_PARTY_VERIFIED"
                                      ? "Re-verify"
                                      : "Verify"}
                                </button>
                                {confirming?.peerKey === friend.peerKey ? (
                                  <div
                                    className="qi-inline"
                                    role="alertdialog"
                                    aria-label={`Confirm ${confirming.action} for ${friend.displayName}`}
                                    data-testid={`friend-confirm-${friend.peerKey}`}
                                  >
                                    <span className="qi-fine max-w-[220px]">
                                      {confirming.action === "block"
                                        ? blockWarning(friend.displayName)
                                        : removalWarning(friend.displayName)}
                                    </span>
                                    <button
                                      type="button"
                                      className="qi-btn qi-btn--accent"
                                      disabled={busy}
                                      onClick={() => {
                                        void doTrustAction(
                                          friend.peerKey,
                                          friend.displayName,
                                          confirming.action,
                                        );
                                      }}
                                      data-testid={`friend-confirm-yes-${friend.peerKey}`}
                                    >
                                      Yes, {confirming.action}
                                    </button>
                                    <button
                                      type="button"
                                      onClick={() => {
                                        setConfirming(null);
                                      }}
                                      aria-label="Cancel"
                                      className="qi-icon-btn"
                                    >
                                      <X className="w-4 h-4" />
                                    </button>
                                  </div>
                                ) : (
                                  <>
                                    <button
                                      type="button"
                                      disabled={busy}
                                      onClick={() => {
                                        void doTrustAction(
                                          friend.peerKey,
                                          friend.displayName,
                                          "block",
                                        );
                                      }}
                                      title="Block this device"
                                      aria-label={`Block ${friend.displayName}`}
                                      className="qi-icon-btn"
                                      data-testid={`friend-block-btn-${friend.peerKey}`}
                                    >
                                      <ShieldOff className="w-3.5 h-3.5" />
                                    </button>
                                    <button
                                      type="button"
                                      disabled={busy}
                                      onClick={() => {
                                        setConfirming({
                                          peerKey: friend.peerKey,
                                          action: "remove",
                                        });
                                      }}
                                      title="Remove friend"
                                      aria-label={`Remove ${friend.displayName}`}
                                      className="qi-icon-btn"
                                      data-testid={`friend-remove-btn-${friend.peerKey}`}
                                    >
                                      {busy && busyAction === "remove" ? (
                                        <Loader2 className="w-3.5 h-3.5 animate-spin" />
                                      ) : (
                                        <Trash2 className="w-3.5 h-3.5" />
                                      )}
                                    </button>
                                  </>
                                )}
                              </div>
                            </div>
                            <p className="qi-fine">{friendStatusCopy(friend, status)}</p>
                            {/*
                              Trust and reachability are shown separately: a
                              blocked device is still reachable, and a friend
                              who is offline is still a friend.
                            */}
                            <p className="mt-1" data-testid={`friend-trust-${friend.peerKey}`}>
                              <span className="qi-chip">
                                {FRIENDSHIP_LABELS[trust[friend.peerKey] ?? "NOT_FRIENDS"]}
                              </span>
                            </p>
                            {trust[friend.peerKey] === "BLOCKED" ? (
                              <button
                                type="button"
                                className="qi-btn mt-2"
                                disabled={busy}
                                onClick={() => {
                                  void doTrustAction(friend.peerKey, friend.displayName, "unblock");
                                }}
                                data-testid={`friend-unblock-btn-${friend.peerKey}`}
                              >
                                Unblock
                              </button>
                            ) : null}
                            {/*
                              A tombstone can be erased, but only once the trust
                              decision has already been made, so deleting a record
                              cannot be used to avoid revoking an identity.
                            */}
                            {trust[friend.peerKey] === "REMOVED" ? (
                              <button
                                type="button"
                                disabled={busy}
                                onClick={() => {
                                  void doPurge(friend.peerKey, friend.displayName);
                                }}
                                className="qi-linkbtn mt-1"
                                data-testid={`friend-purge-btn-${friend.peerKey}`}
                              >
                                {busyKey === friend.peerKey && busyAction === "remove"
                                  ? "Deleting…"
                                  : "Delete this record"}
                              </button>
                            ) : null}
                            {status === "TAILSCALE_PENDING" ? (
                              <div
                                className="qi-card qi-card--sunk mt-3"
                                data-testid={`friend-pending-help-${friend.peerKey}`}
                              >
                                <p className="qi-fine qi-flush">
                                  <strong className="qi-strong">Two separate steps.</strong> If{" "}
                                  {friend.displayName} accepted your link, Movie Party still cannot
                                  reach their device until they join your private network themselves
                                  in the Tailscale app — using the Tailscale invite your network
                                  sends them (email or invite link), not this app. Movie Party
                                  cannot and will never join for them.

                                </p>
                                <div className="mt-3 flex flex-wrap items-center gap-2.5">
                                  <button
                                    type="button"
                                    onClick={() => {
                                      void openTailscaleSetup("OPEN_APP");
                                    }}
                                    className="qi-btn"
                                    data-testid={`friend-open-tailscale-${friend.peerKey}`}
                                  >
                                    Open Tailscale
                                  </button>
                                  {onOpenOnboarding && (
                                    <button type="button" className="qi-linkbtn" onClick={onOpenOnboarding}
                                      data-testid={'friend-connection-help-' + friend.peerKey}>
                                      Connection help
                                    </button>
                                  )}
                                  <span className="qi-fine qi-flush">
                                    Then choose Verify to test the connection.
                                  </span>
                                </div>
                              </div>
                            ) : null}
                          </div>
                        )}
                      </li>
                    );
                  })}
                </ul>
              )}
            </aside>
          </section>
        </main>
        {onOpenOnboarding && (
          <details className="friends-connection-help">
            <summary>Help with Tailscale and reachability</summary>
            <p className="qi-fine">A friend link connects you in Movie Party. If the devices still cannot reach each other, check Tailscale setup separately.</p>
            <button type="button" className="qi-linkbtn" onClick={onOpenOnboarding}
              data-testid="friends-onboarding-btn">Open connection help</button>
          </details>
        )}
      </div>
    </div>
  );
}

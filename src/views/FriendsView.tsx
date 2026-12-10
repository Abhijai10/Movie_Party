import { useCallback, useEffect, useState } from "react";
import { motion } from "framer-motion";
import {
  ArrowLeft,
  Check,
  ChevronRight,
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
import { CinemaButton } from "../components/mp/CinemaButton";
import { InviteCard } from "../components/mp/InviteCard";
import { SilkBackground } from "../components/mp/SilkBackground";
import { StatusIndicator } from "../components/mp/StatusIndicator";
import {
  acceptFriendInvitation,
  blockFriend,
  candidateOnlineFor,
  declineFriendInvitation,
  friendErrorCopy,
  outgoingFriendInvites,
  pendingFriendInvites,
  requestSignedFriendInvite,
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
      try {
        if (accept) {
          const friend = await acceptFriendInvitation(incoming.nonce);
          setNotice(
            `${friend.displayName} is now a friend on this device. Join their private network in the Tailscale app, then come back and verify.`,
          );
        } else {
          await declineFriendInvitation(incoming.nonce);
          setNotice("Invitation declined. Nothing was added.");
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
    <div className="relative w-full min-h-screen flex flex-col" data-testid="friends-screen">
      <div className="fixed inset-0 pointer-events-none">
        <SilkBackground variant="calm" />
      </div>

      <header className="relative z-10 flex items-center justify-between px-12 pt-8">
        <button
          type="button"
          onClick={onBack}
          className="flex items-center gap-2 text-white/60 hover:text-white transition text-sm tracking-wider"
          data-testid="friends-back-btn"
        >
          <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Back
        </button>
        <div className="flex items-center gap-3">
          {onOpenOnboarding ? (
            <CinemaButton
              variant="neutral"
              className="!min-h-11 !px-5"
              onClick={onOpenOnboarding}
              data-testid="friends-onboarding-btn"
            >
              Guided setup
            </CinemaButton>
          ) : null}
          <StatusIndicator state="sync" label="Strict Sync" />
        </div>
      </header>

      <main className="relative z-10 max-w-[1100px] w-full mx-auto px-12 mt-6 pb-20 flex-1 flex flex-col">
        <motion.section
          initial={{ opacity: 0, y: 14 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.5 }}
          className="my-auto"
        >
          <h1 className="font-serif-display text-white text-4xl tracking-[-0.02em]">Friends</h1>
          <p className="mt-3 text-white/50 text-sm max-w-lg leading-relaxed">
            Share your link — your friend scans the QR or opens it on a device with Movie Party.
            Movie Party cannot see whether your messaging app delivered it: they appear here only
            after they accept, under a name you can edit.
          </p>

          {notice != null ? (
            <p
              role="status"
              data-testid="friends-notice"
              className="mt-4 text-sm text-emerald-300/85"
            >
              {notice}
            </p>
          ) : null}
          {actionError != null ? (
            <p
              role="alert"
              data-testid="friends-action-error"
              className="mt-4 text-sm text-[#FCA5A5]"
            >
              {actionError}
            </p>
          ) : null}

          <div className="mt-8 friends-layout" data-testid="friends-grid">
            <div className="space-y-6">
              {invite != null ? (
                <div className="space-y-3 min-w-0 friends-card" data-testid="friends-invite-block">
                  <InviteCard
                    inviteCode={invite.link}
                    title="Your signed invitation"
                    qrHint="Scan to accept"
                  />
                  <p className="text-xs text-white/45 leading-relaxed">
                    This link is your device&apos;s invitation, signed by your Movie Party identity
                    key — {fingerprintHelp(invite.fingerprint)} It holds no network key, no
                    password and no Tailscale credential. Movie Party cannot see whether your
                    messaging app delivered it: it becomes a friendship only when they accept it on
                    their own device, and one link can only be accepted once.{' '}
                    {inviteExpiryCopy(invite.expiresAtMs, Date.now())}
                  </p>
                  <p
                    className="text-xs font-mono-mp text-white/55"
                    data-testid="friends-my-fingerprint"
                  >
                    Your fingerprint: {invite.fingerprint}
                  </p>
                  <CinemaButton
                    variant="neutral"
                    icon={Link2Off}
                    iconPos="left"
                    disabled={revoking === invite.nonce}
                    onClick={() => {
                      void doRevoke(invite.nonce);
                    }}
                    data-testid="friends-revoke-link"
                  >
                    {revoking === invite.nonce ? "Revoking…" : "Revoke this link"}
                  </CinemaButton>
                </div>
              ) : revoked ? (
                <div
                  className="rounded-2xl border border-white/10 bg-white/[0.03] p-5 friends-card"
                  data-testid="friends-link-revoked"
                >
                  <p className="text-sm text-white/70">
                    That link is revoked and can no longer be accepted. Create a new one to invite
                    someone.
                  </p>
                  <div className="mt-3">
                    <CinemaButton onClick={newLink} data-testid="friends-new-link">
                      Create a new link
                    </CinemaButton>
                  </div>
                </div>
              ) : inviteError != null ? (
                <div
                  className="rounded-2xl border border-amber-400/25 bg-amber-400/[0.06] p-5"
                  data-testid="friends-invite-error"
                >
                  <p className="text-sm text-amber-100/90">{inviteError}</p>
                </div>
              ) : (
                <div
                  className="rounded-2xl border border-white/10 bg-white/[0.03] p-5 text-sm text-white/50"
                  data-testid="friends-invite-loading"
                >
                  Creating your friend link…
                </div>
              )}

              {outgoing.filter((row) => row.nonce !== invite?.nonce).length > 0 ? (
                <div
                  className="rounded-2xl border border-white/10 bg-white/[0.03] p-5 friends-card"
                  data-testid="friends-issued-list"
                >
                  <span className="flex items-center gap-2 text-[11px] tracking-[0.28em] uppercase text-white/50">
                    <Link2Off className="w-3.5 h-3.5 shrink-0" /> Links waiting for an answer
                  </span>
                  <p className="mt-2 text-[11px] text-white/45 leading-relaxed">
                    &ldquo;Created&rdquo; only means the link exists on this device. Nothing here
                    says it reached anyone.
                  </p>
                  <ul className="mt-3 space-y-2">
                    {outgoing
                      .filter((row) => row.nonce !== invite?.nonce)
                      .map((row) => (
                        <li
                          key={row.nonce}
                          className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-white/10 bg-white/[0.02] px-3 py-2.5"
                        >
                          <div className="min-w-0">
                            <p className="text-sm text-white/80 truncate">
                              {row.recipientName ?? "Not addressed to one device"}
                            </p>
                            <p className="text-[11px] text-white/45">
                              {inviteExpiryCopy(row.expiresAtMs, Date.now())}
                            </p>
                          </div>
                          <button
                            type="button"
                            disabled={revoking === row.nonce}
                            onClick={() => {
                              void doRevoke(row.nonce);
                            }}
                            className="flex items-center gap-1.5 px-3 py-2 rounded-full bg-white/5 hover:bg-white/10 border border-white/10 transition text-[10px] tracking-widest uppercase text-white/70 disabled:opacity-40"
                            data-testid={`friends-revoke-${row.nonce}`}
                          >
                            {revoking === row.nonce ? (
                              <Loader2 className="w-3 h-3 animate-spin" />
                            ) : (
                              <Link2Off className="w-3 h-3" />
                            )}
                            Revoke
                          </button>
                        </li>
                      ))}
                  </ul>
                </div>
              ) : null}

              {waiting.length > 0 ? (
                <div
                  className="rounded-2xl border border-white/10 bg-white/[0.03] p-5 friends-card"
                  data-testid="friends-waiting-list"
                >
                  <span className="flex items-center gap-2 text-[11px] tracking-[0.28em] uppercase text-white/50">
                    <UserPlus className="w-3.5 h-3.5 shrink-0" /> Waiting for your decision
                  </span>
                  <p className="mt-2 text-[11px] text-white/45 leading-relaxed">
                    Saved on this device, so they survive going offline or restarting. Nothing is
                    added until you review one and accept.
                  </p>
                  <ul className="mt-3 space-y-2">
                    {waiting.map((row) => (
                      <li
                        key={row.nonce}
                        className="flex flex-wrap items-center justify-between gap-2 rounded-xl border border-white/10 bg-white/[0.02] px-3 py-2.5"
                      >
                        <div className="min-w-0">
                          <p className="text-sm text-white/80 truncate">
                            {row.displayName || "A device"}
                          </p>
                          <p className="text-[11px] text-white/45 font-mono-mp break-all">
                            {row.fingerprint}
                          </p>
                          <p className="text-[11px] text-white/45">
                            {inviteExpiryCopy(row.expiresAtMs, Date.now())}
                          </p>
                        </div>
                        <button
                          type="button"
                          onClick={() => {
                            setIncoming(row);
                          }}
                          className="flex items-center gap-1.5 px-3 py-2 rounded-full bg-white/5 hover:bg-white/10 border border-white/10 transition text-[10px] tracking-widest uppercase text-white/70"
                          data-testid={`friends-waiting-review-${row.nonce}`}
                        >
                          Review
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              ) : null}

              <div
                className="rounded-2xl border border-white/10 bg-white/[0.03] p-5 friends-card"
                data-testid="friends-add-from-link"
              >
                <span className="flex items-center gap-2 text-[11px] tracking-[0.28em] uppercase text-white/50">
                  <UserPlus className="w-3.5 h-3.5 shrink-0" /> Have a friend's link?
                </span>
                <div className="mt-3 flex flex-wrap gap-3 min-w-0">
                  <input
                    value={pasteValue}
                    onChange={(event) => {
                      setPasteValue(event.target.value);
                    }}
                    placeholder="Paste movieparty://friend/…"
                    data-testid="friends-paste-input"
                    className={`mp-input font-mono-mp${
                      pasteValue.trim().length > 0 ? " mp-input--filled" : ""
                    }`}
                  />
                  <CinemaButton
                    onClick={() => {
                      void previewInvite(pasteValue);
                    }}
                    disabled={busyAction === "add" || pasteValue.trim().length === 0}
                    icon={busyAction === "add" ? undefined : Plus}
                    data-testid="friends-paste-add-btn"
                  >
                    {busyAction === "add" ? "Reading…" : "Review"}
                  </CinemaButton>
                </div>
                {pasteError != null ? (
                  <p
                    role="alert"
                    className="mt-3 text-sm text-[#FCA5A5]"
                    data-testid="friends-paste-error"
                  >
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
                  className="rounded-2xl border border-[#9F7AEA]/35 bg-[#241d31] p-5 friends-card"
                  role="dialog"
                  aria-label="Friend invitation"
                  data-testid="friends-invite-review"
                >
                  <span className="flex items-center gap-2 text-[11px] tracking-[0.28em] uppercase text-white/60">
                    <UserPlus className="w-3.5 h-3.5 shrink-0" /> Invitation to review
                  </span>
                  <p className="mt-3 text-base text-white/90">{invitePrompt(incoming)}</p>
                  <dl className="mt-3 grid gap-1.5 text-[12px] text-white/55">
                    <div className="flex flex-wrap gap-2">
                      <dt className="tracking-[0.2em] uppercase text-white/40">Identity</dt>
                      <dd className="font-mono-mp">{incoming.fingerprint}</dd>
                    </div>
                  </dl>
                  <p className="mt-2 text-[11px] text-white/45">
                    {fingerprintHelp(incoming.fingerprint)}
                  </p>
                  <p className="mt-1 text-[11px] text-white/45">
                    {inviteExpiryCopy(incoming.expiresAtMs, Date.now())}
                  </p>
                  {incoming.knownState === "BLOCKED" || incoming.knownState === "REMOVED" ? (
                    <p role="alert" className="mt-3 text-sm text-[#FCD34D]">
                      {incoming.warning}
                    </p>
                  ) : null}
                  <div className="mt-4 flex flex-wrap gap-3">
                    <CinemaButton
                      disabled={busyAction === "decide"}
                      onClick={() => {
                        void decide(true);
                      }}
                      data-testid="friends-invite-accept"
                    >
                      {busyAction === "decide" ? "Saving…" : "Accept invitation"}
                    </CinemaButton>
                    <CinemaButton
                      variant="neutral"
                      icon={X}
                      iconPos="left"
                      disabled={busyAction === "decide"}
                      onClick={() => {
                        void decide(false);
                      }}
                      data-testid="friends-invite-decline"
                    >
                      Decline
                    </CinemaButton>
                  </div>
                </div>
              ) : null}
            </div>

            <div
              className="rounded-2xl border border-white/10 bg-white/[0.03] p-5 friends-card"
              data-testid="friends-list-card"
            >
              <div className="flex items-center justify-between">
                <span className="flex items-center gap-2 text-[11px] tracking-[0.28em] uppercase text-white/50">
                  <Users className="w-3.5 h-3.5" /> Your friends
                </span>
                <span className="text-[10px] tracking-widest uppercase text-white/35">
                  {String(friends.length)} saved
                </span>
              </div>

              <div
                className="mt-4 rounded-xl border border-white/10 bg-white/[0.02] px-4 py-3.5"
                data-testid="friends-network-card"
              >
                <div className="flex flex-wrap items-center justify-between gap-2">
                  <span
                    className="flex items-center gap-2 text-sm text-white/80"
                    data-testid="friends-network-label"
                  >
                    {network.tone === "ready" ? (
                      <Wifi className="w-4 h-4 text-emerald-300/80" />
                    ) : network.tone === "off" ? (
                      <WifiOff className="w-4 h-4 text-amber-200/80" />
                    ) : (
                      <RefreshCw className="w-4 h-4 animate-spin text-white/50" />
                    )}
                    {network.label}
                  </span>
                  {onRecheckNetwork ? (
                    <button
                      type="button"
                      onClick={onRecheckNetwork}
                      className="text-[10px] tracking-widest uppercase text-white/55 hover:text-white transition"
                      data-testid="friends-network-recheck"
                    >
                      Check again
                    </button>
                  ) : null}
                </div>
                <p className="mt-1 text-[11px] text-white/45" data-testid="friends-network-detail">
                  {network.detail}
                </p>
                <button
                  type="button"
                  onClick={() => {
                    setTroubleshooting((open) => !open);
                  }}
                  aria-expanded={troubleshooting}
                  className="mt-2 flex items-center gap-1 text-[10px] tracking-widest uppercase text-white/45 hover:text-white/75 transition"
                  data-testid="friends-network-troubleshoot"
                >
                  {troubleshooting ? "Hide network details" : "Troubleshooting"}
                  <ChevronRight
                    className={`w-3 h-3 transition-transform ${troubleshooting ? "rotate-90" : ""}`}
                  />
                </button>
                {troubleshooting ? (
                  <div
                    className="mt-3 space-y-2 rounded-lg border border-white/10 bg-black/20 px-3.5 py-3 text-[11px] text-white/55"
                    data-testid="friends-network-details"
                  >
                    <p>
                      Status:{" "}
                      <span className="font-mono-mp text-white/75">
                        {readiness?.state ?? "reading"}
                      </span>
                    </p>
                    <p>
                      This device:{" "}
                      <span className="font-mono-mp text-white/75">
                        {readiness?.deviceName ?? "—"}
                      </span>
                    </p>
                    <p>
                      Address:{" "}
                      <span className="font-mono-mp text-white/75">{readiness?.ip ?? "—"}</span>
                    </p>
                    {readiness?.message ? <p>{readiness.message}</p> : null}
                    <div className="flex flex-wrap gap-3 pt-1">
                      {onRecheckNetwork ? (
                        <button
                          type="button"
                          onClick={onRecheckNetwork}
                          className="underline underline-offset-2 hover:text-white"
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
                        className="underline underline-offset-2 hover:text-white"
                        data-testid="friends-network-open-app"
                      >
                        Open network app
                      </button>
                      <a
                        href={NETWORK_HELP_URL}
                        target="_blank"
                        rel="noreferrer"
                        className="inline-flex items-center gap-1 underline underline-offset-2 hover:text-white"
                        data-testid="friends-network-help-link"
                      >
                        Install on this device <ExternalLink className="w-3 h-3" />
                      </a>
                      <a
                        href={NETWORK_SHARING_URL}
                        target="_blank"
                        rel="noreferrer"
                        className="inline-flex items-center gap-1 underline underline-offset-2 hover:text-white"
                        data-testid="friends-network-sharing-link"
                      >
                        Share this device <ExternalLink className="w-3 h-3" />
                      </a>
                    </div>
                  </div>
                ) : null}
              </div>

              {friends.length === 0 ? (
                <div className="mt-4 space-y-2" data-testid="friends-empty">
                  <p className="text-sm text-white/60">No friends yet. One link is all it takes:</p>
                  <ol className="space-y-1.5 text-sm leading-relaxed text-white/45">
                    <li>1. Your invitation link above is ready — copy it or show the QR.</li>
                    <li>2. Send it to them in any chat app and ask them to open it.</li>
                    <li>
                      3. They review and approve it on their device. Movie Party sets up the
                      private connection once, then they appear here.
                    </li>
                  </ol>
                </div>
              ) : (
                <ul className="mt-4 space-y-3 friends-scroll">
                  {orderedEntries.map((entry) => {
                    if (entry.kind === "header") {
                      return (
                        <li
                          key={`section-${entry.section.id}`}
                          className="list-none pt-2"
                          data-testid={`friends-section-${entry.section.id}`}
                        >
                          <div className="flex items-center justify-between gap-2">
                            <span className="text-[11px] tracking-[0.22em] uppercase text-white/55">
                              {entry.section.title}
                            </span>
                            <span className="text-[10px] tracking-widest uppercase text-white/35">
                              {String(entry.section.friends.length)}
                            </span>
                          </div>
                          <p className="mt-0.5 text-[11px] text-white/35">{entry.section.hint}</p>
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
                        className="rounded-xl border border-white/10 bg-white/[0.02] px-4 py-3.5"
                        data-testid={`friend-row-${friend.peerKey}`}
                      >
                        {renaming ? (
                          <div className="flex items-center gap-2">
                            <input
                              value={renameValue}
                              onChange={(event) => {
                                setRenameValue(event.target.value);
                              }}
                              aria-label="Friend name"
                              data-testid={`friend-rename-input-${friend.peerKey}`}
                              className="mp-input font-mono-mp"
                            />
                            <button
                              type="button"
                              disabled={busy}
                              onClick={() => {
                                void saveRename(friend.peerKey);
                              }}
                              className="flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-white/5 hover:bg-white/10 border border-white/10 transition text-[10px] tracking-widest uppercase text-white/70 disabled:opacity-40"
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
                              className="flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-white/5 hover:bg-white/10 border border-white/10 transition text-[10px] tracking-widest uppercase text-white/50"
                              data-testid={`friend-rename-cancel-${friend.peerKey}`}
                            >
                              <X className="w-3 h-3" /> Cancel
                            </button>
                          </div>
                        ) : (
                          <div className="min-w-0">
                            <div className="flex items-center justify-between gap-3">
                              <div className="flex items-center gap-2 min-w-0">
                                <p className="text-sm text-white/85 truncate">
                                  {friend.displayName}
                                </p>
                                <button
                                  type="button"
                                  onClick={() => {
                                    setRenamingKey(friend.peerKey);
                                    setRenameValue(friend.displayName);
                                  }}
                                  title="Edit name"
                                  aria-label={`Rename ${friend.displayName}`}
                                  className="text-white/35 hover:text-white transition shrink-0"
                                  data-testid={`friend-rename-btn-${friend.peerKey}`}
                                >
                                  <Pencil className="w-3.5 h-3.5" />
                                </button>
                              </div>
                              <div className="flex items-center gap-2 shrink-0 friends-row-actions">
                                <button
                                  type="button"
                                  disabled={busy}
                                  onClick={() => {
                                    void doVerify(friend.peerKey);
                                  }}
                                  title="Verify the real tunnel connection"
                                  className="flex items-center gap-1.5 px-3 py-1.5 rounded-full bg-white/5 hover:bg-white/10 border border-white/10 transition text-[10px] tracking-widest uppercase text-white/70 disabled:opacity-40"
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
                                    className="flex items-center gap-2"
                                    role="alertdialog"
                                    aria-label={`Confirm ${confirming.action} for ${friend.displayName}`}
                                    data-testid={`friend-confirm-${friend.peerKey}`}
                                  >
                                    <span className="text-[11px] text-white/70 max-w-[220px]">
                                      {confirming.action === "block"
                                        ? blockWarning(friend.displayName)
                                        : removalWarning(friend.displayName)}
                                    </span>
                                    <CinemaButton
                                      variant="neutral"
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
                                    </CinemaButton>
                                    <button
                                      type="button"
                                      onClick={() => {
                                        setConfirming(null);
                                      }}
                                      aria-label="Cancel"
                                      className="text-white/40 hover:text-white transition"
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
                                      className="flex items-center px-2.5 py-1.5 rounded-full bg-white/5 hover:bg-white/10 border border-white/10 transition text-white/40 hover:text-[#FCD34D] disabled:opacity-40"
                                      data-testid={`friend-block-btn-${friend.peerKey}`}
                                    >
                                      <ShieldOff className="w-3 h-3" />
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
                                      className="flex items-center px-2.5 py-1.5 rounded-full bg-white/5 hover:bg-white/10 border border-white/10 transition text-white/40 hover:text-[#FCA5A5] disabled:opacity-40"
                                      data-testid={`friend-remove-btn-${friend.peerKey}`}
                                    >
                                      {busy && busyAction === "remove" ? (
                                        <Loader2 className="w-3 h-3 animate-spin" />
                                      ) : (
                                        <Trash2 className="w-3 h-3" />
                                      )}
                                    </button>
                                  </>
                                )}
                              </div>
                            </div>
                            <p className="mt-1 text-[11px] text-white/45">
                              {friendStatusCopy(friend, status)}
                            </p>
                            {/*
                              Trust and reachability are shown separately: a
                              blocked device is still reachable, and a friend
                              who is offline is still a friend.
                            */}
                            <p
                              className="mt-1 text-[10px] tracking-[0.22em] uppercase text-white/40"
                              data-testid={`friend-trust-${friend.peerKey}`}
                            >
                              {FRIENDSHIP_LABELS[trust[friend.peerKey] ?? "NOT_FRIENDS"]}
                            </p>
                            {trust[friend.peerKey] === "BLOCKED" ? (
                              <CinemaButton
                                variant="neutral"
                                disabled={busy}
                                onClick={() => {
                                  void doTrustAction(friend.peerKey, friend.displayName, "unblock");
                                }}
                                data-testid={`friend-unblock-btn-${friend.peerKey}`}
                              >
                                Unblock
                              </CinemaButton>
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
                                className="mt-1 block text-[11px] tracking-[0.18em] uppercase text-white/35 hover:text-white/70 transition disabled:opacity-40"
                                data-testid={`friend-purge-btn-${friend.peerKey}`}
                              >
                                {busyKey === friend.peerKey && busyAction === "remove"
                                  ? "Deleting…"
                                  : "Delete this record"}
                              </button>
                            ) : null}
                            {status === "TAILSCALE_PENDING" ? (
                              <div
                                className="mt-2.5 rounded-lg border border-amber-400/25 bg-amber-400/[0.05] px-3.5 py-3"
                                data-testid={`friend-pending-help-${friend.peerKey}`}
                              >
                                <p className="text-[11px] leading-relaxed text-amber-100/80">
                                  <strong className="text-amber-200/90">Two separate steps.</strong>{" "}
                                  If {friend.displayName} accepted your link, Movie Party still
                                  cannot reach their device until they join your private network
                                  themselves in the Tailscale app — using the Tailscale invite your
                                  network sends them (email or invite link), not this app. Movie
                                  Party cannot and will never join for them.
                                  {onOpenOnboarding
                                    ? " Guided setup (top right) walks both steps in one place."
                                    : ""}
                                </p>
                                <div className="mt-2.5 flex flex-wrap items-center gap-2.5">
                                  <button
                                    type="button"
                                    onClick={() => {
                                      void openTailscaleSetup("OPEN_APP");
                                    }}
                                    className="flex items-center gap-1.5 px-3 py-1.5 rounded-full border border-amber-300/30 bg-amber-300/10 hover:bg-amber-300/20 transition text-[10px] tracking-widest uppercase text-amber-100/90"
                                    data-testid={`friend-open-tailscale-${friend.peerKey}`}
                                  >
                                    Open Tailscale
                                  </button>
                                  <span className="text-[10px] text-white/40">
                                    Then hit Verify to test the real connection.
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
            </div>
          </div>
        </motion.section>
      </main>
    </div>
  );
}

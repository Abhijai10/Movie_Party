import { Copy, Users } from "lucide-react";
import { useEffect, useState } from "react";
import { tailnetPeers, type StoredFriend, type TailnetPeersView } from "../../backend/appRuntime";
import { presenceFor } from "../../invites/friendSections";
import { inviteExpiryCopy, previewRoomInvite } from "../../invites/roomPreview";

type PartyInviteFriendsProps = {
  friends: readonly StoredFriend[];
  /** A live peer reading when the caller has one; the component loads its own otherwise. */
  peers?: TailnetPeersView | null;
  inviteCode: string;
  /** Name shown in the prepared chat message; the host's own device name. */
  hostName?: string | null;
};

/**
 * "Invite a friend" for the lobby.
 *
 * A party invitation is a bearer link: Movie Party cannot deliver it, so the
 * component prepares a message and copies it, then says exactly that. It never
 * claims a friend has been invited or will see anything.
 */
export function PartyInviteFriends({
  friends,
  peers: peersProp,
  inviteCode,
  hostName = null,
}: PartyInviteFriendsProps) {
  const [loadedPeers, setLoadedPeers] = useState<TailnetPeersView | null>(null);
  const peers = peersProp !== undefined ? peersProp : loadedPeers;

  useEffect(() => {
    if (peersProp !== undefined) return;
    let cancelled = false;
    void tailnetPeers()
      .then((view) => {
        if (!cancelled) setLoadedPeers(view);
      })
      .catch(() => {
        // Leave presence unknown; a failed read must not look like "offline".
      });
    return () => {
      cancelled = true;
    };
  }, [peersProp]);
  const [copiedFor, setCopiedFor] = useState<string | null>(null);
  const [copyError, setCopyError] = useState<string | null>(null);

  useEffect(() => {
    if (copiedFor == null) return;
    const timer = setTimeout(() => {
      setCopiedFor(null);
    }, 2400);
    return () => {
      clearTimeout(timer);
    };
  }, [copiedFor]);

  const preview = previewRoomInvite(inviteCode);

  const copyFor = async (friend: StoredFriend) => {
    if (!preview.ok) return;
    const greeting = hostName ? `${hostName} invited you to a Movie Party.` : "You're invited to a Movie Party.";
    const message = `${greeting}\n\nJoin here: ${inviteCode}\n\nThis link is for one room and expires ${inviteExpiryCopy(preview.expiresInMs).replace("Expires in ", "in ")}.`;
    try {
      await navigator.clipboard.writeText(message);
      setCopiedFor(friend.peerKey);
      setCopyError(null);
    } catch {
      setCopiedFor(null);
      setCopyError("Movie Party couldn't use the clipboard. Copy the room link above instead.");
    }
  };

  if (friends.length === 0) {
    return (
      <div
        className="rounded-2xl border border-white/10 bg-white/[0.02] p-5"
        data-testid="lobby-invite-friends-empty"
      >
        <div className="flex items-center gap-2">
          <Users className="w-3.5 h-3.5 text-white/50" />
          <span className="text-[11px] tracking-[0.24em] uppercase text-white/50">Invite a friend</span>
        </div>
        <p className="mt-2 text-sm text-white/45">
          No saved friends yet. Copy the room link above and send it in any chat — or add a friend
          from the Friends screen first.
        </p>
      </div>
    );
  }

  return (
    <div
      className="rounded-2xl border border-white/10 bg-white/[0.02] p-5"
      data-testid="lobby-invite-friends"
    >
      <div className="flex items-center justify-between gap-3">
        <div className="flex items-center gap-2">
          <Users className="w-3.5 h-3.5 text-white/50" />
          <span className="text-[11px] tracking-[0.24em] uppercase text-white/50">Invite a friend</span>
        </div>
        <span className="text-[10px] tracking-widest uppercase text-white/35">
          {preview.ok ? inviteExpiryCopy(preview.expiresInMs) : "Link unavailable"}
        </span>
      </div>

      <div className="mt-3 space-y-2">
        {friends.slice(0, 6).map((friend) => {
          const presence = presenceFor(friend, peers);
          return (
            <div key={friend.peerKey} className="flex items-center justify-between gap-3">
              <span className="flex min-w-0 items-center gap-2 text-sm text-white/75">
                <span
                  aria-hidden="true"
                  className={`h-1.5 w-1.5 rounded-full ${
                    presence === "online"
                      ? "bg-emerald-300"
                      : presence === "offline"
                        ? "bg-white/25"
                        : "bg-amber-200/60"
                  }`}
                />
                <span className="truncate">{friend.displayName}</span>
                <span className="text-[10px] uppercase tracking-widest text-white/35">
                  {presence === "online" ? "online" : presence === "offline" ? "offline" : "unknown"}
                </span>
              </span>
              <button
                type="button"
                onClick={() => {
                  void copyFor(friend);
                }}
                disabled={!preview.ok}
                className="flex items-center gap-1.5 rounded-full border border-white/10 bg-white/5 px-3 py-1.5 text-[10px] tracking-widest uppercase text-white/70 transition hover:bg-white/10 disabled:opacity-30"
                data-testid={`lobby-invite-${friend.peerKey}`}
              >
                {copiedFor === friend.peerKey ? (
                  <Copy className="w-3 h-3 text-emerald-300" />
                ) : (
                  <Copy className="w-3 h-3" />
                )}
                {copiedFor === friend.peerKey ? "Copied" : "Copy invite"}
              </button>
            </div>
          );
        })}
      </div>

      <p className="mt-3 text-[11px] leading-relaxed text-white/35" data-testid="lobby-invite-hint">
        {copiedFor != null
          ? "Room link copied with a ready-to-send message. Send it yourself — Movie Party can't deliver it, and your friend still chooses to join."
          : preview.ok
            ? "Picks a friend, copies a ready-to-send message with this room's temporary link, and leaves delivery to you."
            : "The room link is not readable yet. Wait for the room to finish opening."}
      </p>
      {copyError ? (
        <p className="mt-2 text-[11px] text-amber-100/90" role="alert" data-testid="lobby-invite-error">
          {copyError}
        </p>
      ) : null}
    </div>
  );
}

import { friendErrorCopy } from "../backend/appRuntime";
import { classifyInviteLink, routeInviteTarget } from "./linkRouting";

export type LiveInviteRoom = { id: string; generation: number; isHost: boolean; reconnecting?: boolean };

export function pendingInviteNotice(hasQueued: boolean, firstRunDone: boolean, tailscaleReady: boolean) {
  if (!hasQueued) return null;
  if (!tailscaleReady) return "Your invitation is saved in this window. Connect Tailscale to review it.";
  if (!firstRunDone) return "Your invitation is saved in this window. Finish setup to review it.";
  return null;
}

export function describeNativeInvite(
  raw: string,
  liveRoom: LiveInviteRoom | null,
  localDeviceId: string | undefined,
  nowMs = Date.now(),
) {
  const target = classifyInviteLink(raw, nowMs);
  const route = routeInviteTarget(target);
  const preview = target.kind === "room" && target.preview.ok ? target.preview : null;
  if (route.error) {
    return { title: "Invitation unavailable", description: route.error, openLabel: null, route };
  }
  if (preview && preview.roomCode === liveRoom?.id && (liveRoom.isHost || !liveRoom.reconnecting)) {
    return { title: "You’re already in this party", description: "This link is for the party you already have open.", openLabel: null, route };
  }
  if (preview && localDeviceId && preview.hostDeviceId === localDeviceId) {
    return { title: "This is your invitation", description: "You can share this link with your movie partner, but you cannot join your own invitation.", openLabel: null, route };
  }
  const title = target.kind === "friend" ? "Friend invitation" : "Party invitation";
  return {
    title,
    description: liveRoom?.isHost
      ? "Opening this invitation will end your current party for everyone. The invitation still needs your review."
      : liveRoom
        ? "Opening this invitation will leave your current party. The invitation still needs your review."
        : "Review the invitation before choosing whether to accept.",
    openLabel: liveRoom ? liveRoom.isHost ? "End party and review" : "Leave and review" : "Review invitation",
    route,
  };
}

/** Only fixed, user-facing review messages are shown by the native modal. */
export class InviteReviewNotice extends Error {}

export async function checkFriendBeforeSwitch(
  link: string,
  preview: (link: string) => Promise<unknown>,
) {
  try {
    await preview(link);
  } catch (error) {
    throw new InviteReviewNotice(friendErrorCopy(error, "Movie Party couldn’t review that friend invitation."));
  }
}

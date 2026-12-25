import type { MobileCapability, MobileDeviceView, MobileStatus } from "../backend/appRuntime";

/**
 * Wording for Settings › Mobile companion.
 *
 * The phone remote is a security surface, so the copy says what is true in the
 * state the person is actually in: no Tailscale, no phone paired, a code that is
 * about to expire, or a phone whose access was just removed. Keeping that in one
 * pure module means the contract test can pin the sentences without a DOM.
 */

export const MOBILE_CAPABILITIES: MobileCapability[] = [
  "controlPlayback",
  "sendChat",
  "react",
  "watchlist",
  "schedule",
];

export const MOBILE_CAPABILITY_LABELS: Record<MobileCapability, string> = {
  viewRoom: "See the room",
  controlPlayback: "Play and pause",
  sendChat: "Send chat",
  react: "Send reactions",
  watchlist: "Change the watchlist",
  schedule: "Answer or cancel planned watches",
};

/** `483921` reads as `483 921` in a panel, the way it is typed on a phone. */
export function groupedPairingCode(code: string | null | undefined): string | null {
  if (!code) return null;
  const digits = code.replace(/\D/g, "").slice(0, 6);
  if (digits.length !== 6) return null;
  return `${digits.slice(0, 3)} ${digits.slice(3)}`;
}

export function mobileHeadline(status: MobileStatus | null): string {
  if (!status) return "Reading the remote's state…";
  if (status.error) return status.enabled ? "Waiting for private Tailscale." : "The phone remote could not start.";
  if (!status.enabled) return "Off. Turn it on to control this party from a phone.";
  if (status.pairingCode) return "On. One code pairs one phone.";
  return "On. No code is open — issue one to pair another phone.";
}

export function mobileSubline(status: MobileStatus | null): string {
  if (!status) return "";
  if (status.error) {
    return "Both devices need Tailscale, and Movie Party needs to be running on this desktop. Connect Tailscale to resume the remote.";
  }
  if (!status.enabled) {
    return "The desktop serves one page on its private Tailscale address. No account, no cloud, and the phone can never become the host.";
  }
  if (status.devices.length === 0) {
    return "Scan the code with the phone that is on your tailnet, then type the six digits. Nothing is reachable from the public internet.";
  }
  return "Commands from these phones are applied here, by this desktop. Removing one takes its access away on its next tap.";
}

export function mobileUrlLine(status: MobileStatus | null): string | null {
  if (!status || !status.url) return null;
  return `Phone address: ${status.url}`;
}

/** Whole seconds remaining on the open code, or null when none is open. */
export function pairingSecondsLeft(status: MobileStatus | null): number | null {
  if (!status || !status.pairingCode || status.pairingSecondsLeft === null) return null;
  return Math.max(0, Math.floor(status.pairingSecondsLeft));
}

export function pairingClock(seconds: number | null): string {
  if (seconds === null) return "";
  const minutes = Math.floor(seconds / 60);
  const rest = seconds % 60;
  return `${String(minutes)}:${String(rest).padStart(2, "0")}`;
}

export function relativeSeen(lastSeenAtMs: number, nowMs: number): string {
  const seconds = Math.max(0, Math.round((nowMs - lastSeenAtMs) / 1000));
  if (seconds < 45) return "just now";
  const minutes = Math.round(seconds / 60);
  if (minutes < 60) return `${String(minutes)} min ago`;
  const hours = Math.round(minutes / 60);
  if (hours < 24) return `${String(hours)} h ago`;
  return `${String(Math.round(hours / 24))} d ago`;
}

export function deviceLine(device: MobileDeviceView, nowMs: number): string {
  const seen = device.online ? "Connected now" : `Seen ${relativeSeen(device.lastSeenAtMs, nowMs)}`;
  return `${device.platform} · ${seen}`;
}

export function deviceCapabilityList(device: MobileDeviceView): string {
  if (device.capabilities.length === 0) return "No permissions";
  return device.capabilities.map((capability) => MOBILE_CAPABILITY_LABELS[capability]).join(", ");
}

export function canAddDevice(status: MobileStatus | null): boolean {
  if (!status) return false;
  return status.enabled && !!status.url && status.devices.length < status.maxDevices;
}

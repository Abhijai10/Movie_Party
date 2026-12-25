// Media discovery and control: the only two things the companion does to a tab.
//
// The extension never reads a tab on a timer and never watches the rest of the
// browser. Both calls here happen because the user clicked, which is what
// `activeTab` pays for, or because the session they started is still running for
// that same tab. The browser namespace is injected so one implementation serves
// Chrome, Edge and Safari.

import { applyMediaCommand, probeMedia } from "./media.js";

/**
 * Read the tab's address, title and player state. Returns null when the page
 * cannot be read — the caller reports that rather than inventing a reading.
 */
export async function observeTab(api, tabId) {
  if (tabId === null || tabId === undefined) return null;
  if (typeof api?.scripting?.executeScript !== "function") return null;
  try {
    const [injection] = await api.scripting.executeScript({
      target: { tabId },
      func: probeMedia,
    });
    return injection?.result ?? null;
  } catch {
    // The page refused, or the user has since moved off it.
    return null;
  }
}

/**
 * Apply one canonical command in the page. A page that cannot be scripted, a
 * closed tab or a player that refuses all come back as an outcome the app can
 * show, never as a thrown error the popup would report as a dead connection.
 */
export async function applyCommand(api, tabId, command) {
  if (tabId === null || tabId === undefined) return { ok: false, reason: "NoMedia" };
  if (typeof api?.scripting?.executeScript !== "function") {
    return { ok: false, reason: "Unsupported" };
  }
  try {
    const [injection] = await api.scripting.executeScript({
      target: { tabId },
      func: applyMediaCommand,
      args: [command.action, command.positionMs, command.documentId, command.observedUrl, command.durationMs, command.mediaEpoch, command.operationNonce],
    });
    const result = injection?.result;
    if (!result || typeof result !== "object") return { ok: false, reason: "NotReady" };
    return result;
  } catch {
    return { ok: false, reason: "NotReady" };
  }
}

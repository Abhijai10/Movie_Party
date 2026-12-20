// What the companion reads from, and does to, the tab's own media element.
//
// `probeMedia` and `applyMediaCommand` are injected with `scripting.executeScript`,
// so each one must stand alone: the browser serialises the function, runs it in
// the page and throws away this module. They may use page globals and their
// arguments, nothing else — no imports, no closure over this file.

/**
 * Injected: describe the page and its players. Never throws; when there is no
 * player it says so, and the app shows "no player on this tab" rather than a
 * freeze at 0:00.
 */
export function probeMedia() {
  try {
    const documentKey = "__moviePartyCompanionDocument";
    const documentId = globalThis[documentKey] ??= globalThis.crypto.randomUUID();
    const boxed = [...document.querySelectorAll("video, audio")];
    const candidates = boxed.filter((node) => {
      if (node.tagName === "AUDIO") return true;
      const box = node.getBoundingClientRect();
      return !(box.width < 2 && box.height < 2);
    });
    const score = (node) => {
      const box = node.getBoundingClientRect();
      return (
        (Number.isFinite(node.duration) ? 1 : 0) * 1e9 + box.width * box.height + node.readyState
      );
    };
    candidates.sort((a, b) => score(b) - score(a));
    const el = candidates[0] ?? null;

    const fullscreen =
      Boolean(document.fullscreenElement) || Boolean(document.webkitFullscreenElement);
    const pictureInPicture =
      Boolean(document.pictureInPictureElement) ||
      Boolean(document.webkitPictureInPictureElement);

    if (!el) {
      return {
        ok: true,
        url: location.href,
        title: document.title || "",
        count: 0,
        documentId,
        media: null,
        fullscreen,
        pictureInPicture,
      };
    }

    const position = Number.isFinite(el.currentTime) ? el.currentTime : 0;
    // How much is actually buffered ahead of the playhead: the range that
    // contains it. A page that exposes no ranges has buffered nothing yet.
    let bufferAhead = 0;
    try {
      for (let index = 0; index < el.buffered.length; index += 1) {
        const start = el.buffered.start(index);
        const end = el.buffered.end(index);
        if (start <= position + 0.5 && end >= position) {
          bufferAhead = Math.max(bufferAhead, end - position);
        }
      }
    } catch {
      bufferAhead = 0;
    }

    return {
      ok: true,
      url: location.href,
      title: document.title || "",
      count: candidates.length,
      documentId,
      media: {
        positionMs: Math.round(position * 1000),
        durationMs: Number.isFinite(el.duration) ? Math.round(el.duration * 1000) : 0,
        bufferMs: Math.max(0, Math.round(bufferAhead * 1000)),
        readyState: el.readyState,
        paused: el.paused,
        ended: el.ended,
        seeking: el.seeking,
        muted: el.muted,
        rate: el.playbackRate,
      },
      fullscreen,
      pictureInPicture,
    };
  } catch {
    return { ok: false, url: "", title: "", count: 0, media: null, fullscreen: false, pictureInPicture: false };
  }
}

/**
 * Injected: apply one command to the page's player and say what happened.
 * `play()` is refused by autoplay policy on a tab the user has not touched; that
 * is `Blocked`, never a silent success.
 */
export async function applyMediaCommand(action, positionMs, expectedDocument, expectedUrl, expectedDuration) {
  try {
    if (expectedDocument && (globalThis.__moviePartyCompanionDocument !== expectedDocument
        || location.href !== expectedUrl)) return { ok: false, reason: "NotReady" };
    const candidates = [...document.querySelectorAll("video, audio")].filter((node) => {
      if (node.tagName === "AUDIO") return true;
      const box = node.getBoundingClientRect();
      return !(box.width < 2 && box.height < 2);
    });
    const score = (node) => {
      const box = node.getBoundingClientRect();
      return (
        (Number.isFinite(node.duration) ? 1 : 0) * 1e9 + box.width * box.height + node.readyState
      );
    };
    candidates.sort((a, b) => score(b) - score(a));
    const el = candidates[0];
    if (!el) return { ok: false, reason: "NoMedia" };
    if (expectedDocument && (candidates.length !== 1
        || (Number.isFinite(expectedDuration)
            && (!Number.isFinite(el.duration) || Math.abs(el.duration * 1000 - expectedDuration) > 1500)))) {
      return { ok: false, reason: "NotReady" };
    }

    if (action === "play") {
      try {
        await el.play();
      } catch (error) {
        return {
          ok: false,
          reason: error && error.name === "NotAllowedError" ? "Blocked" : "NotReady",
        };
      }
      return { ok: true, positionMs: Math.round(el.currentTime * 1000) };
    }
    if (action === "pause") {
      el.pause();
      return { ok: true, positionMs: Math.round(el.currentTime * 1000) };
    }
    if (action === "seek") {
      if (!Number.isFinite(positionMs) || positionMs < 0) return { ok: false, reason: "NotReady" };
      if (el.readyState === 0) return { ok: false, reason: "NotReady" };
      let target = positionMs / 1000;
      if (Number.isFinite(el.duration)) target = Math.min(target, el.duration);
      try {
        const seekable = el.seekable;
        if (seekable && seekable.length > 0) {
          const low = seekable.start(0);
          const high = seekable.end(seekable.length - 1);
          // A live edge has no range before it: land inside what can be played
          // instead of setting a time the player will clamp unpredictably.
          if (target < low || target > high) target = Math.min(Math.max(target, low), high);
        }
      } catch {
        // Ranges are advisory; a player without them still takes a time.
      }
      el.currentTime = target;
      return { ok: true, positionMs: Math.round(target * 1000) };
    }
    return { ok: false, reason: "Unsupported" };
  } catch {
    return { ok: false, reason: "NotReady" };
  }
}

/** The closed vocabulary a page refusal may use. */
export const COMMAND_ERRORS = Object.freeze(["Blocked", "Unsupported", "NoMedia", "NotReady"]);

/**
 * The command slot of a reply, validated. An id is required: without one the
 * page could not be acknowledged, so an unidentifiable command is ignored rather
 * than applied and left unsettled.
 */
export function parseCommand(reply) {
  const command = reply && typeof reply === "object" ? reply.command : null;
  if (!command || typeof command !== "object") return null;
  const id = command.id;
  if (!Number.isSafeInteger(id) || id <= 0) return null;
  const action = typeof command.action === "string" ? command.action : "";
  if (!["play", "pause", "seek"].includes(action)) return null;
  const positionMs = Number.isSafeInteger(command.positionMs) ? command.positionMs : null;
  const documentId = typeof command.documentId === "string" ? command.documentId : null;
  const durationMs = Number.isSafeInteger(command.durationMs) ? command.durationMs : null;
  return { id, action, positionMs, documentId, durationMs };
}

/**
 * A probe result as the signed report fields. Absent media stays absent: the
 * protocol has no "probably 0 seconds" and the app must not invent one.
 */
export function reportFromProbe(probe) {
  if (!probe || probe.ok !== true) return { mediaCount: 0 };
  const media = probe.media;
  const fields = {
    url: probe.url,
    title: probe.title,
    documentId: probe.documentId,
    mediaCount: Number.isInteger(probe.count) ? probe.count : 0,
    fullscreen: Boolean(probe.fullscreen),
    pictureInPicture: Boolean(probe.pictureInPicture),
  };
  if (!media) return fields;
  return {
    ...fields,
    positionMs: media.positionMs,
    durationMs: media.durationMs,
    bufferMs: media.bufferMs,
    readyState: media.readyState,
    paused: media.paused,
    ended: media.ended,
    seeking: media.seeking,
  };
}

/** A page outcome as an ack or a refusal, in the closed vocabulary. */
export function ackFromOutcome(commandId, outcome) {
  if (outcome && outcome.ok === true) return { appliedCommand: commandId };
  const reason =
    outcome && COMMAND_ERRORS.includes(outcome.reason) ? outcome.reason : "NotReady";
  return { answeredCommand: commandId, commandError: reason };
}

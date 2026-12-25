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
    // Isolated-world identity: the source address/object is compared here only,
    // never reported to the bridge. Never inspect manifests or protected bytes.
    const registry = globalThis.__moviePartyCompanionPlayers ??= new WeakMap();
    const epochFor = (node) => {
      let entry = registry.get(node);
      if (!entry) {
        entry = { id: crypto.randomUUID(), address: node.currentSrc, source: node.srcObject,
          encrypted: false, active: null, last: null };
        const retire = () => { entry.id = crypto.randomUUID(); entry.active = null; entry.last = null; };
        node.addEventListener?.("emptied", retire);
        node.addEventListener?.("loadstart", retire);
        node.addEventListener?.("encrypted", () => { entry.encrypted = true; retire(); });
        registry.set(node, entry);
      }
      if (entry.address !== node.currentSrc || entry.source !== node.srcObject) {
        entry.address = node.currentSrc;
        entry.source = node.srcObject;
        entry.id = crypto.randomUUID();
        entry.active = null;
        entry.last = null;
      }
      return entry;
    };
    // The injection is serialized standalone. The next injection reuses this
    // document-local isolated-world closure, not a page-owned JS global.
    globalThis.__moviePartyCompanionEpoch = epochFor;
    const entry = el && epochFor(el);
    // An opaque MediaSource/blob, MediaStream, or absent source cannot prove
    // ordinary title/timeline identity. The selected tab remains report-only.
    const mediaEpoch = candidates.length === 1 && entry && !entry.encrypted && !el.mediaKeys
      && !el.srcObject && /^https:\/\//.test(el.currentSrc) && Number.isFinite(el.duration)
      ? entry.id : null;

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
      mediaEpoch,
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
export async function applyMediaCommand(action, positionMs, expectedDocument, expectedUrl,
  expectedDuration, expectedMediaEpoch, operationNonce) {
  const refuse = (reason = "NotReady") => ({ ok: false, reason });
  try {
    if (!["play", "pause", "seek"].includes(action)) return refuse("Unsupported");
    const players = () => [...document.querySelectorAll("video, audio")].filter((node) => {
      if (node.tagName === "AUDIO") return true;
      const box = node.getBoundingClientRect();
      return !(box.width < 2 && box.height < 2);
    });
    const candidates = players();
    if (candidates.length === 0) return refuse("NoMedia");
    const el = candidates[0];
    const epochFor = globalThis.__moviePartyCompanionEpoch;
    if (typeof epochFor !== "function" || candidates.length !== 1
      || typeof expectedDocument !== "string" || typeof expectedMediaEpoch !== "string"
      || typeof operationNonce !== "string" || !/^[a-zA-Z0-9-]{8,96}$/.test(operationNonce)) return refuse();
    const entry = epochFor(el);
    const owned = () => {
      const now = players();
      return globalThis.__moviePartyCompanionDocument === expectedDocument
        && location.href === expectedUrl && now.length === 1 && now[0] === el
        && epochFor(el).id === expectedMediaEpoch && !entry.encrypted && !el.mediaKeys
        && !el.srcObject && /^https:\/\//.test(el.currentSrc)
        && !el.ended && Number.isFinite(el.currentTime)
        && Number.isFinite(expectedDuration) && Number.isFinite(el.duration)
        && Math.abs(el.duration * 1000 - expectedDuration) <= 1500;
    };
    // Initial admission still needs an eligible decoder. A real native seek
    // may temporarily drop readyState to HAVE_METADATA without replacing
    // the document, player or source. That is pending, not a lost owner.
    if (!owned() || el.readyState < 2 || entry.active !== null || entry.last === operationNonce) return refuse();
    const target = positionMs / 1000;
    // Every seekable interval matters. A gap is not a playable time; never
    // silently clamp it to a different position or report the assigned target.
    const seekable = () => {
      if (!Number.isFinite(positionMs) || positionMs < 0 || target > el.duration) return false;
      for (let i = 0; i < el.seekable.length; i++) {
        if (el.seekable.start(i) <= target && target <= el.seekable.end(i)) return true;
      }
      return false;
    };
    if (action === "seek" && !seekable()) return refuse();
    const stamp = { nonce: operationNonce };
    entry.active = stamp;
    entry.last = operationNonce;
    const deadline = performance.now() + 3000;
    const delay = (ms) => new Promise((resolve) => setTimeout(resolve, ms));
    try {
      if (action === "play") {
        // A stuck play promise must not block the extension's polling forever.
        // No autoplay-policy workaround. Abort the observation on denial.
        const attempt = Promise.resolve(el.play()).then(() => true, (error) =>
          error?.name === "NotAllowedError" ? "Blocked" : false);
        const result = await Promise.race([attempt, delay(1000).then(() => false)]);
        if (result !== true) {
          if (result === false && owned() && entry.active === stamp) el.pause();
          return refuse(result === "Blocked" ? "Blocked" : "NotReady");
        }
      } else if (action === "pause") el.pause();
      else el.currentTime = target;
      // Same coordinator tolerance (SyncPolicy::TUNED.seek_tolerance_ms).
      // Use the document's monotonic clock, never wall time.
      let since = null, from = 0;
      while (performance.now() <= deadline) {
        if (!owned() || entry.active !== stamp) return refuse();
        const ms = Math.round(el.currentTime * 1000);
        // A target assignment (or a transient low readyState) is never a
        // terminal receipt; wait within the same immutable owner's deadline.
        const stable = el.readyState >= 2 && !el.seeking && (action === "seek"
          ? seekable() && Math.abs(ms - positionMs) <= 250
          : action === "pause" ? el.paused : !el.paused);
        const now = performance.now();
        if (!stable) since = null;
        else if (since === null) { since = now; from = ms; }
        else if (now - since >= 125) {
          const valid = action === "play" ? ms - from >= 40
            : action === "pause" ? Math.abs(ms - from) <= 25 : true;
          if (valid) return { ok: true, positionMs: ms, mediaEpoch: expectedMediaEpoch,
            operationNonce, observedFromMs: from, observedForMs: Math.floor(now - since) };
          if (action === "pause") { since = now; from = ms; }
        }
        await delay(25);
      }
      return refuse();
    } finally {
      if (entry.active === stamp) entry.active = null;
    }
  } catch {
    return refuse();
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
  const mediaEpoch = typeof command.mediaEpoch === "string" ? command.mediaEpoch : null;
  const operationNonce = typeof command.operationNonce === "string" ? command.operationNonce : null;
  return { id, action, positionMs, documentId, durationMs, mediaEpoch, operationNonce };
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
    mediaEpoch: probe.mediaEpoch ?? undefined,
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
  if (outcome?.ok === true && typeof outcome.mediaEpoch === "string"
      && typeof outcome.operationNonce === "string" && Number.isSafeInteger(outcome.observedFromMs)
      && Number.isSafeInteger(outcome.observedForMs)) {
    return { appliedCommand: commandId, mediaEpoch: outcome.mediaEpoch, operationNonce: outcome.operationNonce,
      observedFromMs: outcome.observedFromMs, observedForMs: outcome.observedForMs };
  }
  const reason =
    outcome && COMMAND_ERRORS.includes(outcome.reason) ? outcome.reason : "NotReady";
  return { answeredCommand: commandId, commandError: reason };
}

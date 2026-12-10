// The shared companion core: every browser gets exactly this behaviour.
//
// The worker never reads a tab on a timer and never watches the rest of the
// browser. Every read it performs follows an explicit click in the popup, which
// is what `activeTab` grants and what keeps ordinary browsing untouched.
//
// `api` is the extension namespace (`chrome` on Chrome/Edge, `browser` where a
// polyfill provides it, Safari's injected namespace in the Safari package). The
// core calls only the members it needs, so one implementation serves all three.

import {
  HOST_NAME,
  PROTOCOL_VERSION,
  buildMessage,
  canonicalPayload,
  guidanceFor,
  parseResponse,
} from "./protocol.js";
import { canSend, initialState, nextSequence, reduce, Phase } from "./session.js";
import { decodeSecret, deriveToken } from "./auth.js";
import { isProviderUrl } from "./permissions.js";
import { observeTab } from "./discovery.js";

/** Which known browser this worker runs in, from the worker's own UA string.
 * Chrome's UA also says "Safari", so the checks run most-specific first. */
export function detectBrowser(userAgent = globalThis.navigator?.userAgent ?? "") {
  if (/Edg\//.test(userAgent)) return "edge";
  if (/Chrom(e|ium)\//.test(userAgent)) return "chrome";
  if (/Safari\//.test(userAgent)) return "safari";
  return "unknown";
}

export function createCompanion(api, options = {}) {
  let session = initialState();
  let secret = null;
  // Reported once per handshake so Settings can name the browser. Nothing
  // authorizes on it: the app treats it as display text.
  const browser = typeof options.browser === "string" ? options.browser : "unknown";

  /**
   * The app sends the session key as unpadded base64url (`URL_SAFE_NO_PAD`).
   * `atob()` accepts only the standard alphabet, so every `-` or `_` makes it
   * throw — roughly three keys in four. `decodeSecret` is the one decoder that
   * understands both, and it is the only thing allowed to touch a stored key.
   */
  async function loadPairedSecret() {
    const stored = await api.storage.local.get([
      "companionSecret",
      "companionProtocol",
      "companionCapabilities",
      "companionSequence",
    ]);
    if (stored.companionProtocol !== PROTOCOL_VERSION) return null;
    const bytes = decodeSecret(stored.companionSecret);
    if (bytes === null) return null;
    const storedSequence = stored.companionSequence;
    return {
      secret: bytes,
      capabilities: Array.isArray(stored.companionCapabilities) ? stored.companionCapabilities : [],
      // Sequences must only move forward across a service-worker restart, so the
      // last one used is persisted next to the key. 0 means "start at 1".
      sequence: Number.isSafeInteger(storedSequence) && storedSequence > 0 ? storedSequence : 0,
    };
  }

  async function persistSequence(sequence) {
    try {
      await api.storage.local.set({ companionSequence: sequence });
    } catch {
      // Losing the stored counter costs a re-pair, never a sent command.
    }
  }

  /** One message to Movie Party, through the bridge. Failures become states. */
  async function send(kind, fields = {}) {
    if (secret === null) {
      session = reduce(session, { type: "PAIRING_REJECTED" });
      return { ok: false, error: "NotPaired", guidance: guidanceFor("NotPaired") };
    }
    if (!canSend(session, kind)) {
      return { ok: false, error: "CapabilityDisabled", guidance: guidanceFor("CapabilityDisabled") };
    }
    const sequence = nextSequence(session);
    // Bind the sequence, the kind and the payload into one MAC: a frame whose
    // URL, title or position was rewritten after signing is refused, even though
    // the sequence and kind still match.
    const token = await deriveToken(secret, sequence, kind, canonicalPayload(fields));
    const message = buildMessage({ kind, sequence, token, ...fields });
    session = { ...session, sequence };
    // Persist before sending: if the worker dies mid-command, resuming must skip
    // the spent sequence rather than replay it and be refused as stale.
    await persistSequence(sequence);
    let reply;
    try {
      reply = await api.runtime.sendNativeMessage(HOST_NAME, message);
    } catch {
      // The bridge is unreachable: no manifest, no app, or the browser closed it.
      session = reduce(session, { type: "HOST_UNREACHABLE" });
      return { ok: false, error: "ExtensionMissing", guidance: guidanceFor("ExtensionMissing") };
    }
    const parsed = parseResponse(reply);
    if (!parsed) {
      session = reduce(session, { type: "VERSION_MISMATCH" });
      return { ok: false, error: "MalformedFrame", guidance: guidanceFor("MalformedFrame") };
    }
    if (!parsed.ok && parsed.error === "VersionMismatch") {
      session = reduce(session, { type: "VERSION_MISMATCH" });
    }
    return parsed;
  }

  async function activateTab(tabId, url) {
    if (!isProviderUrl(url)) {
      session = reduce(session, { type: "SELECT_TAB", tabId, url });
      return { ok: false, error: "OriginNotAllowed", guidance: guidanceFor("OriginNotAllowed") };
    }
    session = reduce(session, { type: "SELECT_TAB", tabId, url });
    const identified = await send("identifyTab", { url, tabId });
    if (!identified.ok) return identified;
    return {
      ok: true,
      phase: session.phase,
      host: new URL(url).host,
      granted: [...session.granted],
    };
  }

  async function disconnect() {
    session = reduce(session, { type: "DISCONNECT" });
    secret = null;
    await api.storage.local.remove([
      "companionSecret",
      "companionProtocol",
      "companionCapabilities",
      "companionSequence",
    ]);
    return { ok: true };
  }

  async function handle(message) {
    const kind = typeof message?.type === "string" ? message.type : "";
    switch (kind) {
      case "STATUS":
        return {
          ok: true,
          phase: session.phase,
          error: session.error,
          granted: [...session.granted],
        };
      case "BEGIN": {
        const stored = await loadPairedSecret();
        if (stored) {
          secret = stored.secret;
          // A service worker can be suspended at any time; resuming must
          // continue the sequence Movie Party last saw, never restart at 1.
          session = reduce(
            { ...initialState(), phase: Phase.NeedsPairing },
            {
              type: "PAIRED",
              capabilities: stored.capabilities,
              startSequence: stored.sequence,
            },
          );
          return { ok: true, phase: session.phase, capabilities: [...session.available] };
        }
        session = reduce(session, { type: "ENABLE" });
        return { ok: true, phase: session.phase };
      }
      case "PAIR": {
        // The app issues a short code and the user types it here; Movie Party
        // then returns the session key over the channel the browser has already
        // pinned to this extension id.
        const code = typeof message.code === "string" ? message.code.trim() : "";
        if (code.length < 6 || code.length > 24) {
          return { ok: false, error: "PairingFailed", guidance: guidanceFor("PairingFailed") };
        }
        session = reduce(session, { type: "ENABLE" });
        const sequence = nextSequence(session);
        let reply;
        try {
          reply = await api.runtime.sendNativeMessage(
            HOST_NAME,
            buildMessage({ kind: "handshake", sequence, code, browser }),
          );
        } catch {
          session = reduce(session, { type: "HOST_UNREACHABLE" });
          return {
            ok: false,
            error: "ExtensionMissing",
            guidance: guidanceFor("ExtensionMissing"),
          };
        }
        const parsed = parseResponse(reply);
        const secretBytes = parsed?.ok ? decodeSecret(parsed.secret) : null;
        if (!parsed?.ok || secretBytes === null) {
          session = reduce(session, { type: "PAIRING_REJECTED" });
          return { ok: false, error: "PairingFailed", guidance: guidanceFor("PairingFailed") };
        }
        // The app answers with the operations this provider really supports.
        // Storing them means a reconnect cannot quietly gain a capability.
        const capabilities = Array.isArray(parsed.capabilities) ? parsed.capabilities : [];
        secret = secretBytes;
        await api.storage.local.set({
          companionSecret: parsed.secret,
          companionProtocol: PROTOCOL_VERSION,
          companionCapabilities: capabilities,
          companionSequence: sequence,
        });
        session = reduce(session, { type: "PAIRED", startSequence: sequence, capabilities });
        return { ok: true, phase: session.phase, capabilities };
      }
      case "USE_ACTIVE_TAB": {
        const [tab] = await api.tabs.query({ active: true, currentWindow: true });
        if (!tab?.id || typeof tab.url !== "string") {
          return {
            ok: false,
            error: "PermissionDenied",
            guidance: guidanceFor("PermissionDenied"),
          };
        }
        return activateTab(tab.id, tab.url);
      }
      case "REPORT_CONTENT": {
        const observed = await observeTab(api, session.tabId);
        return send("reportContent", {
          url: observed?.url ?? session.url,
          tabId: session.tabId,
          title: observed?.title,
          durationMs: observed?.durationMs,
          positionMs: observed?.positionMs,
          paused: observed?.paused,
        });
      }
      case "REPORT_PLAYBACK":
        return send("reportPlayback", { tabId: session.tabId });
      case "NAVIGATE":
        return send("requestNavigation", { url: message.url, tabId: session.tabId });
      case "CONTROL":
        return send("controlPlayback", {
          action: message.action,
          positionMs: message.positionMs,
          tabId: session.tabId,
        });
      case "BACK":
        session = reduce(session, { type: "BACK_TO_READY" });
        return { ok: true, phase: session.phase };
      case "DISCONNECT":
        return disconnect();
      default:
        return { ok: false, error: "MalformedFrame", guidance: guidanceFor("MalformedFrame") };
    }
  }

  function start() {
    // Only the tab the user chose. Nothing else in the browser is observed, and
    // when that tab leaves the provider allowlist the session ends rather than
    // following the user around the web.
    api.tabs.onUpdated.addListener((tabId, changeInfo) => {
      if (session.phase !== Phase.Active || tabId !== session.tabId) return;
      if (changeInfo.status !== "complete" && !changeInfo.url) return;
      api.tabs
        .get(tabId)
        .then((tab) => {
          if (typeof tab.url === "string" && isProviderUrl(tab.url)) {
            session = { ...session, url: tab.url };
            void send("reportContent", { url: tab.url, tabId });
          } else {
            session = reduce(session, { type: "TAB_CHANGED" });
          }
        })
        .catch(() => reduce(session, { type: "TAB_CHANGED" }));
    });

    api.tabs.onRemoved.addListener((tabId) => {
      if (session.phase === Phase.Active && tabId === session.tabId) {
        session = reduce(session, { type: "BROWSER_CLOSED" });
      }
    });

    api.runtime.onMessage.addListener((message, _sender, respond) => {
      // A rejected handler used to close the port with no reply at all, which the
      // popup can only report as a dead connection. Every failure now gets an
      // answer the popup can show.
      handle(message).then(respond, () =>
        respond({ ok: false, error: "MalformedFrame", guidance: guidanceFor("MalformedFrame") }),
      );
      return true;
    });
  }

  return { handle, start };
}

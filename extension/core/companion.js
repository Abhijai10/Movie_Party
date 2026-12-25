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
import { isProviderUrl, publicProviderUrl } from "./permissions.js";
import { applyCommand, observeTab } from "./discovery.js";
import { ackFromOutcome, parseCommand, reportFromProbe } from "./media.js";

/** Poll only a selected tab; the room's scheduled Play window is 500 ms. */
export const TICK_MS = 250;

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
  let outgoing = Promise.resolve();
  let authority = 0;
  const retired = () => ({ ok: false, error: "TabChanged", guidance: guidanceFor("TabChanged") });
  function send(kind, fields = {}) {
    const captured = authority;
    const call = outgoing.then(() => sendOne(kind, fields, captured));
    outgoing = call.catch(() => {});
    return call;
  }

  async function sendOne(kind, fields, captured) {
    if (captured !== authority) return retired();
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
    if (captured !== authority) return retired();
    const message = buildMessage({ kind, sequence, token, ...fields });
    session = { ...session, sequence };
    // Persist before sending: if the worker dies mid-command, resuming must skip
    // the spent sequence rather than replay it and be refused as stale.
    await persistSequence(sequence);
    if (captured !== authority) return retired();
    let reply;
    try {
      reply = await api.runtime.sendNativeMessage(HOST_NAME, message);
    } catch {
      // The bridge is unreachable: no manifest, no app, or the browser closed it.
      if (captured !== authority) return retired();
      await retireTab("HOST_UNREACHABLE");
      return { ok: false, error: "ExtensionMissing", guidance: guidanceFor("ExtensionMissing") };
    }
    if (captured !== authority) return retired();
    const parsed = parseResponse(reply);
    if (!parsed || parsed.kind !== kind) {
      await retireTab("VERSION_MISMATCH");
      return { ok: false, error: "MalformedFrame", guidance: guidanceFor("MalformedFrame") };
    }
    if (!parsed.ok && parsed.error === "NotPaired") {
      // Desktop restart or explicit re-pair in another profile. A stored grant
      // cannot recreate a pairing the desktop no longer recognizes.
      await disconnect();
    } else if (!parsed.ok && parsed.error === "VersionMismatch") {
      await retireTab("VERSION_MISMATCH");
    }
    return parsed;
  }

  // ---- the active session: one selected tab and one operation at a time

  let timer = null;
  let inFlight = false;
  let misses = 0;
  // An ack or a refusal rides on the next report, then is forgotten. Holding it
  // for a second report would make the app settle the same command twice.
  let pendingAck = null;
  let selectedDocument = null;
  let lastCommandError = null;
  let lastProbe = null;
  let lastCommandId = 0;

  async function rememberTab(tabId, url, documentId) {
    try {
      await api.storage.local.set({ companionTab: { tabId, url, documentId } });
    } catch {
      // Without the stored tab a suspended worker cannot resume the session; the
      // user points the popup at the tab again, which costs one click.
    }
  }

  async function forgetTab() {
    try {
      await api.storage.local.remove(["companionTab"]);
    } catch {
      // Nothing to do: a stale entry is checked against `tabs.get` on resume.
    }
  }

  function stopTicking() {
    if (timer !== null) {
      clearInterval(timer);
      timer = null;
    }
  }

  function retireTab(event) {
    authority += 1;
    stopTicking();
    selectedDocument = null;
    pendingAck = null;
    lastProbe = null;
    lastCommandId = 0;
    lastCommandError = null;
    misses = 0;
    session = reduce(session, { type: event });
    return forgetTab();
  }

  function startTicking() {
    stopTicking();
    timer = setInterval(() => {
      void tick();
    }, TICK_MS);
  }

  /**
   * One read, one report, at most one command applied. Nothing here decides what
   * should play: the app is the only authority and this tick only answers it.
   */
  async function tick(depth = 0) {
    if (session.phase !== Phase.Active || session.tabId === null) {
      stopTicking();
      return;
    }
    if (inFlight) return;
    inFlight = true;
    try {
      const tabId = session.tabId;
      const captured = authority;
      const tab = await api.tabs.get(tabId).catch(() => null);
      if (captured !== authority) return;
      if (!isProviderUrl(tab?.url)) {
        await retireTab(tab === null ? "BROWSER_CLOSED" : "TAB_CHANGED");
        return;
      }
      const probe = await observeTab(api, tabId);
      if (captured !== authority || session.phase !== Phase.Active) return;
      if (probe === null || typeof probe.documentId !== "string") {
        // A page mid-navigation refuses scripting for a moment. Only a run of
        // failures means the tab is really gone.
        misses += 1;
        if (misses >= 5) {
          await retireTab("TAB_CHANGED");
        }
        return;
      }
      misses = 0;
      lastProbe = probe;
      const url = publicProviderUrl(probe.url);
      if (url === null) {
        await retireTab("TAB_CHANGED");
        return;
      }
      // A reload or in-tab title switch is observable, but it is not authority
      // to operate on a new document. Only a fresh explicit selection can be
      // confirmed by Movie Party.
      if (selectedDocument?.documentId !== probe.documentId || selectedDocument.url !== url) {
        await send("identifyTab", { url, tabId, documentId: probe.documentId, mediaEpoch: probe.mediaEpoch ?? undefined });
        if (captured === authority) await retireTab("TAB_CHANGED");
        return;
      }
      const fields = { tabId, ...reportFromProbe(probe), url };
      if (pendingAck && pendingAck.tabId === tabId && pendingAck.documentId === probe.documentId
          && pendingAck.mediaEpoch === probe.mediaEpoch) {
        Object.assign(fields, pendingAck.fields);
      }
      const reply = await send("reportPlayback", fields);
      if (captured !== authority) return;
      if (!reply.ok) {
        if (reply.error === "TabChanged") await retireTab("TAB_CHANGED");
        if (reply.error === "PermissionDenied") await retireTab("PERMISSION_DENIED");
        return;
      }
      pendingAck = null;
      const command = parseCommand(reply);
      if (command === null || command.documentId !== probe.documentId
          || !command.mediaEpoch || command.mediaEpoch !== probe.mediaEpoch
          || !command.operationNonce || command.id <= lastCommandId
          || session.tabId !== tabId || selectedDocument?.documentId !== probe.documentId) return;

      lastCommandId = command.id;
      const outcome = await applyCommand(api, tabId, { ...command, observedUrl: probe.url });
      if (captured !== authority) return;
      const matched = !outcome?.ok || (outcome.mediaEpoch === command.mediaEpoch
        && outcome.operationNonce === command.operationNonce);
      const ack = ackFromOutcome(command.id, matched ? outcome : { ok: false, reason: "NotReady" });
      pendingAck = { tabId, documentId: probe.documentId, mediaEpoch: probe.mediaEpoch,
        fields: { ...ack, operationNonce: command.operationNonce } };
      lastCommandError = ack.commandError ?? null;

      // Hands the ack over at once: a pause that reports a second late is a
      // second of film the room watched at the wrong time.
      if (depth < 2) {
        inFlight = false;
        await tick(depth + 1);
      }
    } finally {
      inFlight = false;
    }
  }

  /**
   * Resume the tab this session was watching, if it is still there. A worker is
   * suspended at any time (Safari after seconds, Chrome after thirty), so the
   * session has to be able to come back without the user doing anything.
   */
  async function resumeTab() {
    const captured = authority;
    let stored;
    try {
      stored = (await api.storage.local.get(["companionTab"])).companionTab;
    } catch {
      return false;
    }
    if (captured !== authority) return false;
    const tabId = stored && Number.isSafeInteger(stored.tabId) ? stored.tabId : null;
    if (tabId === null) return false;
    let tab;
    try {
      tab = await api.tabs.get(tabId);
    } catch {
      await forgetTab();
      return false;
    }
    const url = publicProviderUrl(tab?.url);
    if (url === null || url !== stored.url || typeof stored.documentId !== "string") {
      // The tab navigated somewhere else while the worker slept: that is a
      // different page, and it is not this user's consent any more.
      await forgetTab();
      return false;
    }
    const probe = await observeTab(api, tabId);
    if (captured !== authority) return false;
    if (probe?.documentId !== stored.documentId || publicProviderUrl(probe.url) !== url) {
      await forgetTab();
      return false;
    }
    session = reduce(session, { type: "SELECT_TAB", tabId, url });
    const identified = await send("identifyTab", { url, tabId, documentId: probe.documentId, mediaEpoch: probe.mediaEpoch ?? undefined });
    if (captured !== authority) return false;
    if (!identified.ok) {
      await retireTab("TAB_CHANGED");
      return false;
    }
    selectedDocument = { documentId: probe.documentId, url };
    await rememberTab(tabId, url, probe.documentId);
    if (captured !== authority) return false;
    startTicking();
    void tick();
    return true;
  }

  async function activateTab(tabId, url) {
    if (secret === null) {
      return { ok: false, error: "NotPaired", guidance: guidanceFor("NotPaired") };
    }
    const cleared = retireTab("BACK_TO_READY");
    const captured = authority;
    await cleared;
    if (captured !== authority) return retired();
    if (!isProviderUrl(url)) {
      return { ok: false, error: "OriginNotAllowed", guidance: guidanceFor("OriginNotAllowed") };
    }
    const probe = await observeTab(api, tabId);
    if (captured !== authority) return retired();
    const publicUrl = publicProviderUrl(probe?.url);
    if (publicUrl === null || typeof probe?.documentId !== "string") {
      return { ok: false, error: "PermissionDenied", guidance: guidanceFor("PermissionDenied") };
    }
    session = reduce(session, { type: "SELECT_TAB", tabId, url: publicUrl });
    const identified = await send("identifyTab", { url: publicUrl, tabId, documentId: probe.documentId, mediaEpoch: probe.mediaEpoch ?? undefined });
    if (captured !== authority) return identified;
    if (!identified.ok) {
      await retireTab("TAB_CHANGED");
      return identified;
    }
    selectedDocument = { documentId: probe.documentId, url: publicUrl };
    await rememberTab(tabId, publicUrl, probe.documentId);
    if (captured !== authority) return retired();
    startTicking();
    void tick();
    return {
      ok: true,
      phase: session.phase,
      host: new URL(url).host,
      granted: [...session.granted],
    };
  }

  async function disconnect() {
    secret = null;
    await retireTab("DISCONNECT");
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
        if (session.phase === Phase.Active && selectedDocument !== null) {
          return {
            ok: true, phase: session.phase, capabilities: [...session.available],
            granted: [...session.granted], host: new URL(selectedDocument.url).host,
          };
        }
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
          // Resuming also resumes the tab: a suspended worker that woke up is
          // the same session, not a new one, so the movie keeps reporting.
          if (await resumeTab()) {
            return {
              ok: true,
              phase: session.phase,
              capabilities: [...session.available],
              granted: [...session.granted],
              host: session.url ? new URL(session.url).host : undefined,
            };
          }
          return { ok: true, phase: session.phase, capabilities: [...session.available] };
        }
        secret = null;
        await retireTab("DISCONNECT");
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
        await disconnect();
        const captured = authority;
        const sequence = nextSequence(session);
        let reply;
        try {
          reply = await api.runtime.sendNativeMessage(
            HOST_NAME,
            buildMessage({ kind: "handshake", sequence, code, browser }),
          );
        } catch {
          if (captured !== authority) return retired();
          await retireTab("HOST_UNREACHABLE");
          return {
            ok: false,
            error: "ExtensionMissing",
            guidance: guidanceFor("ExtensionMissing"),
          };
        }
        if (captured !== authority) return retired();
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
        if (captured !== authority) return retired();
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
        const captured = authority;
        const observed = await observeTab(api, session.tabId);
        if (captured !== authority) return retired();
        if (observed !== null) lastProbe = observed;
        const url = publicProviderUrl(observed?.url);
        if (url === null || !selectedDocument || observed.documentId !== selectedDocument.documentId || url !== selectedDocument.url) {
          return { ok: false, error: "TabChanged", guidance: guidanceFor("TabChanged") };
        }
        return send("reportContent", { ...reportFromProbe(observed), url, tabId: session.tabId });
      }
      case "REPORT_PLAYBACK": {
        // A manual report still reads the page: the popup's numbers must be the
        // ones the app has, not a stale copy.
        const captured = authority;
        const probe = await observeTab(api, session.tabId);
        if (captured !== authority) return retired();
        if (probe !== null) lastProbe = probe;
        const url = publicProviderUrl(probe?.url);
        if (url === null || !selectedDocument || probe.documentId !== selectedDocument.documentId || url !== selectedDocument.url) {
          return { ok: false, error: "TabChanged", guidance: guidanceFor("TabChanged") };
        }
        return send("reportPlayback", { ...reportFromProbe(probe), url, tabId: session.tabId });
      }
      case "NAVIGATE":
        return send("requestNavigation", { url: message.url, tabId: session.tabId });
      case "CONTROL":
        return send("controlPlayback", {
          action: message.action,
          positionMs: message.positionMs,
          tabId: session.tabId,
        });
      case "BACK":
        // Stepping back removes the saved selection as well as the timer.
        await retireTab(secret === null ? "DISCONNECT" : "BACK_TO_READY");
        return { ok: true, phase: session.phase };
      case "DISCONNECT":
        return disconnect();
      case "SESSION_STATUS":
        return {
          ok: true,
          phase: session.phase,
          tabId: session.tabId,
          // What the page last said, for the popup and the app's own panel.
          media: lastProbe?.media ?? null,
          mediaCount: lastProbe?.count ?? 0,
          fullscreen: Boolean(lastProbe?.fullscreen),
          pictureInPicture: Boolean(lastProbe?.pictureInPicture),
          lastCommandError,
        };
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
      const captured = authority;
      api.tabs
        .get(tabId)
        .then((tab) => {
          if (captured !== authority) return;
          if (typeof tab.url === "string" && isProviderUrl(tab.url)) {
            // The tick observes the real active document; a navigation
            // event's URL alone cannot re-authorize the new document.
            misses = 0;
            void tick();
          } else {
            void retireTab("TAB_CHANGED");
          }
        })
        .catch(() => {
          if (captured === authority) void retireTab("BROWSER_CLOSED");
        });
    });

    api.tabs.onRemoved.addListener((tabId) => {
      if (session.phase === Phase.Active && tabId === session.tabId) {
        void retireTab("BROWSER_CLOSED");
      }
    });

    // The user can take site access back at any time (Safari: the extension's
    // "Allow" switch, Chrome: Site access). Once it is gone, reading the tab is
    // no longer something this user agreed to, so the session ends.
    if (api.permissions?.onRemoved?.addListener) {
      api.permissions.onRemoved.addListener(() => {
        if (session.phase === Phase.Active) {
          void retireTab("PERMISSION_DENIED");
        }
      });
    }

    // Safari suspends a content-blocking service worker within seconds, and
    // Chrome after about thirty idle ones. The alarm is what brings the session
    // back without the user noticing: the worker wakes, sees the paired key and
    // the tab still on the allowlisted page, and resumes reporting. Missed alarms
    // are honest slack — Safari may coalesce a 1-minute alarm to a few.
    if (api.alarms?.create) {
      api.alarms.create("companion-resume", { periodInMinutes: 1 });
      api.alarms.onAlarm.addListener((alarm) => {
        if (alarm?.name !== "companion-resume") return;
        if (secret === null) return;
        if (session.phase === Phase.Active && session.tabId !== null) {
          if (timer === null) {
            startTicking();
            void tick();
          }
          return;
        }
        void resumeTab();
      });
    }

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

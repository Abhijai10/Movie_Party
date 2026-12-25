// Drives the real service worker with a chrome stub.
//
// The pure modules were well covered and the wiring between them was not, which
// is exactly where the pairing path broke: the app encodes the session key as
// unpadded base64url and the worker decoded it with `atob()`, which throws on
// `-` and `_` — roughly three keys in four. Nothing here mocks that decode.

import { createHmac } from "node:crypto";
import { beforeEach, describe, expect, it, vi } from "vitest";

const PROTOCOL_VERSION = 4;
const DOCUMENT = "fixture-document-1";
const PROVIDER_URL = "https://www.youtube.com/watch?v=dQw4w9WgXcQ";

function base64url(bytes) {
  return Buffer.from(bytes)
    .toString("base64")
    .replace(/\+/g, "-")
    .replace(/\//g, "_")
    .replace(/=+$/, "");
}

/**
 * A 32-byte key whose base64url form contains both `-` and `_`. That is the
 * shape the old `atob()` call rejected, and it is the common case: a random
 * 32-byte key contains at least one of those characters ~74% of the time.
 */
function urlCharSecret() {
  for (let seed = 1; seed < 4096; seed++) {
    const bytes = Uint8Array.from({ length: 32 }, (_, index) => (seed * 37 + index * 11) & 0xff);
    const text = base64url(bytes);
    if (text.includes("-") && text.includes("_")) return { bytes, text };
  }
  throw new Error("no candidate key contained both base64url characters");
}

function chromeStub({
  storage = new Map(),
  nativeReply,
  storageWrite,
  tabUrl = PROVIDER_URL,
  scripting,
} = {}) {
  const sent = [];
  const scriptCalls = [];
  let removable = null;
  let onTabRemoved = null;
  let onTabUpdated = null;
  let onMessage = null;

  const chrome = {
    storage: {
      local: {
        async get(keys) {
          const found = {};
          for (const key of keys) if (storage.has(key)) found[key] = storage.get(key);
          return found;
        },
        async set(values) {
          if (storageWrite) storageWrite(values);
          for (const [key, value] of Object.entries(values)) storage.set(key, value);
        },
        async remove(keys) {
          for (const key of keys) storage.delete(key);
        },
      },
    },
    runtime: {
      async sendNativeMessage(host, message) {
        sent.push({ host, message });
        return nativeReply(message);
      },
      onMessage: {
        addListener(listener) {
          onMessage = listener;
        },
      },
    },
    tabs: {
      onUpdated: { addListener(listener) { onTabUpdated = listener; } },
      onRemoved: { addListener(listener) { onTabRemoved = listener; } },
      async query() {
        return [{ id: 4, url: PROVIDER_URL }];
      },
      async get() {
        return { id: 4, url: typeof tabUrl === "function" ? tabUrl() : tabUrl };
      },
    },
    permissions: {
      onRemoved: { addListener(listener) { removable = listener; } },
      async remove() {},
    },
    scripting: {
      async executeScript(request) {
        scriptCalls.push(request);
        if (scripting) return scripting(request);
        return [{ result: { ok: true, documentId: DOCUMENT, url: PROVIDER_URL, count: 0 } }];
      },
    },
  };

  return {
    chrome,
    sent,
    scriptCalls,
    storage,
    /** The listener the extension registered for a permission change. */
    revokePermission() {
      removable?.();
    },
    closeTab() {
      onTabRemoved?.(4);
    },
    updateTab(url) {
      onTabUpdated?.(4, { url });
    },
    ask(message) {
      return new Promise((resolve) => {
        if (!onMessage) throw new Error("the worker never registered a message listener");
        onMessage(message, {}, resolve);
      });
    },
  };
}

const handshakeReply = (
  secretText,
  capabilities = ["identify_tab", "report_content", "report_playback", "control_playback"],
) => (message) => message.kind === "handshake" ? ({
  kind: "handshake",
  ok: true,
  secret: secretText,
  capabilities,
}) : ({ kind: message.kind, ok: true });

let mock;

async function startWorker(options, existingStorage) {
  mock = chromeStub({ ...options, storage: existingStorage ?? options?.storage });
  vi.stubGlobal("chrome", mock.chrome);
  return import("./background.js");
}

describe("companion service worker", () => {
  beforeEach(() => {
    vi.resetModules();
    vi.unstubAllGlobals();
  });

  it("pairs with a base64url key that atob rejects", async () => {
    const { text } = urlCharSecret();
    // The premise, asserted rather than assumed: this is the string the old
    // code handed to atob() and the popup never saw a reply.
    expect(() => atob(text)).toThrow();

    await startWorker({ nativeReply: handshakeReply(text) });
    const reply = await mock.ask({ type: "PAIR", code: "ABCD2345" });

    expect(reply.ok).toBe(true);
    expect(reply.phase).toBe("READY");
    expect(mock.storage.get("companionSecret")).toBe(text);
    expect(mock.storage.get("companionProtocol")).toBe(PROTOCOL_VERSION);
    // The handshake spent sequence 1; the next command must be 2.
    expect(mock.storage.get("companionSequence")).toBe(1);
  });

  it("signs sequence, kind and payload the way the app verifies them", async () => {
    const { bytes, text } = urlCharSecret();
    await startWorker({ nativeReply: handshakeReply(text) });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    const selected = await mock.ask({ type: "USE_ACTIVE_TAB" });
    expect(selected.ok).toBe(true);

    const { message } = mock.sent.at(-1);
    expect(message.kind).toBe("identifyTab");
    expect(message.url).toBe(PROVIDER_URL);

    // Recomputed here with OpenSSL, independently of the worker's WebCrypto.
    const canonical =
      `url:${Buffer.byteLength(message.url)}:${message.url}` +
      `|tabId:${Buffer.byteLength(String(message.tabId))}:${message.tabId}` +
      `|documentId:${Buffer.byteLength(DOCUMENT)}:${DOCUMENT}`;
    const expected = createHmac("sha256", Buffer.from(bytes))
      .update(`${message.sequence}:identifyTab:${canonical}`)
      .digest("base64url");
    expect(message.token).toBe(expected);

    // The MAC really covers the payload: the same sequence and kind with a
    // different URL is a different signature.
    const other = createHmac("sha256", Buffer.from(bytes))
      .update(
        `${message.sequence}:identifyTab:` +
          `url:${Buffer.byteLength("https://www.netflix.com/title/1")}:https://www.netflix.com/title/1` +
          `|tabId:${Buffer.byteLength(String(message.tabId))}:${message.tabId}`,
      )
      .digest("base64url");
    expect(other).not.toBe(message.token);
  });

  it("resumes the sequence after the service worker is suspended and revived", async () => {
    const { text } = urlCharSecret();
    await startWorker({ nativeReply: handshakeReply(text) });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    await mock.ask({ type: "USE_ACTIVE_TAB" });
    const firstSequence = mock.sent.at(-1).message.sequence;
    expect(mock.storage.get("companionSequence")).toBe(firstSequence);

    // Chrome evicts an idle MV3 worker: module state is gone, storage is not.
    vi.resetModules();
    const revived = await startWorker(
      { nativeReply: (message) => ({ kind: message.kind, ok: true }) },
      mock.storage,
    );
    expect(revived).toBeDefined();
    const begun = await mock.ask({ type: "BEGIN" });
    expect(begun.ok).toBe(true);
    // M7B: the tab comes back with the session. The app cannot push into a
    // browser, so a worker that forgot its tab would stop reporting mid-film and
    // nothing on the other end would notice.
    expect(begun.phase).toBe("ACTIVE");
    expect(begun.host).toBe("www.youtube.com");

    const resumedSequence = mock.sent.at(-1).message.sequence;
    expect(resumedSequence).toBeGreaterThan(firstSequence);
    expect(mock.storage.get("companionSequence")).toBe(resumedSequence);
    // No sequence is reused: a frame that verified once must never verify again.
    const sequences = mock.sent.map((entry) => entry.message.sequence);
    expect(new Set(sequences).size).toBe(sequences.length);
  });

  it("refuses a successful-looking reply for another request kind", async () => {
    const { text } = urlCharSecret();
    await startWorker({ nativeReply: (message) => message.kind === "handshake"
      ? handshakeReply(text)(message)
      : { kind: "reportPlayback", ok: true } });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    const selected = await mock.ask({ type: "USE_ACTIVE_TAB" });
    expect(selected.ok).toBe(false);
    expect(mock.storage.has("companionTab")).toBe(false);
  });

  it("reports the page's real numbers and applies the command the app sends", async () => {
    const { text } = urlCharSecret();
    const probe = {
      ok: true,
      url: PROVIDER_URL,
      documentId: DOCUMENT,
      mediaEpoch: "test-media-epoch",
      title: "A Film",
      count: 1,
      media: {
        positionMs: 42_000,
        durationMs: 600_000,
        bufferMs: 9_000,
        readyState: 4,
        paused: false,
        ended: false,
        seeking: false,
        muted: false,
        rate: 1,
      },
      fullscreen: false,
      pictureInPicture: false,
    };
    let delivered = false;
    await startWorker({
      nativeReply: (message) => {
        if (message.kind === "handshake") return handshakeReply(text)(message);
        if (message.kind === "reportPlayback" && !delivered) {
          delivered = true;
          return { kind: "reportPlayback", ok: true, command: { id: 7, action: "pause", documentId: DOCUMENT, durationMs: 600_000,
            mediaEpoch: "test-media-epoch", operationNonce: "fixture-operation" } };
        }
        return { kind: message.kind, ok: true };
      },
      scripting: (request) => {
        if (request.func?.name === "probeMedia") return [{ result: probe }];
        // Simulated API response only. Real DOM dwell is tested independently.
        probe.media.paused = true;
        return [{ result: { ok: true, positionMs: 42_000, mediaEpoch: "test-media-epoch",
          operationNonce: "fixture-operation", observedFromMs: 42_000, observedForMs: 150 } }];
      },
    });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    const started = performance.now();
    await mock.ask({ type: "USE_ACTIVE_TAB" });
    // The tick is fire-and-forget: report, apply, then the ack report.
    await new Promise((resolve) => setTimeout(resolve, 60));
    const roundTripMs = performance.now() - started;

    const reports = mock.sent
      .map((entry) => entry.message)
      .filter((message) => message.kind === "reportPlayback");
    expect(reports.length).toBeGreaterThanOrEqual(1);
    const first = reports[0];
    // The page's numbers, not a claimed perfect buffer.
    expect(first.positionMs).toBe(42_000);
    expect(first.durationMs).toBe(600_000);
    expect(first.bufferMs).toBe(9_000);
    expect(first.readyState).toBe(4);
    expect(first.mediaCount).toBe(1);
    expect(first.tabId).toBe(4);

    // The command was applied in the page, by name, with the seek argument.
    const applied = mock.scriptCalls.filter((call) => call.func?.name === "applyMediaCommand");
    expect(applied).toHaveLength(1);
    expect(applied[0].args).toEqual(["pause", null, DOCUMENT, PROVIDER_URL, 600_000, "test-media-epoch", "fixture-operation"]);
    // Every read addressed the tab the user chose, and no other.
    for (const call of mock.scriptCalls) expect(call.target.tabId).toBe(4);

    // And the ack went out immediately, not a tick later.
    const acks = reports.filter((report) => report.appliedCommand === 7);
    expect(acks).toHaveLength(1);
    expect(acks[0].tabId).toBe(4);
    expect(acks[0]).toMatchObject({ paused: true, mediaEpoch: "test-media-epoch", operationNonce: "fixture-operation" });

    // What the companion adds to a command's path: report out, command back,
    // applied in the page, ack out — inside one tick, no extra second. A loose
    // bound so a loaded machine does not fail the suite; the figure is printed so
    // the number in the M7B report can be traced to a run.
    console.log(`companion command round trip: ${roundTripMs.toFixed(1)} ms`);
    expect(roundTripMs).toBeLessThan(250);
  });

  it("ends the session when the user takes site access away", async () => {
    const { text } = urlCharSecret();
    await startWorker({ nativeReply: handshakeReply(text) });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    const used = await mock.ask({ type: "USE_ACTIVE_TAB" });
    expect(used.phase).toBe("ACTIVE");
    expect(mock.storage.has("companionTab")).toBe(true);

    // Safari's per-site switch or Chrome's Site access: the user has taken the
    // permission back, so reading the tab is no longer something they agreed to.
    mock.revokePermission();
    const status = await mock.ask({ type: "STATUS" });
    expect(status.phase).not.toBe("ACTIVE");
    expect(mock.storage.has("companionTab")).toBe(false);
  });

  it("drops a stored tab that navigated somewhere else while the worker slept", async () => {
    const { text } = urlCharSecret();
    await startWorker({ nativeReply: handshakeReply(text) });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    await mock.ask({ type: "USE_ACTIVE_TAB" });
    expect(mock.storage.get("companionTab")?.tabId).toBe(4);

    vi.resetModules();
    await startWorker(
      {
        nativeReply: (message) => ({ kind: message.kind, ok: true }),
        tabUrl: "https://example.com/somewhere-else",
      },
      mock.storage,
    );
    const begun = await mock.ask({ type: "BEGIN" });
    expect(begun.ok).toBe(true);
    // The tab still exists, but it is not the page the user allowed any more.
    expect(begun.phase).toBe("READY");
    expect(mock.storage.has("companionTab")).toBe(false);
  });

  it("retires a closed tab even if its last playback reply finishes after closure", async () => {
    const { text } = urlCharSecret();
    let release;
    await startWorker({
      nativeReply: (message) => {
        if (message.kind === "handshake") return handshakeReply(text)(message);
        if (message.kind === "reportPlayback") return new Promise((resolve) => { release = resolve; });
        return { kind: message.kind, ok: true };
      },
    });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    expect((await mock.ask({ type: "USE_ACTIVE_TAB" })).phase).toBe("ACTIVE");
    await vi.waitFor(() => expect(release).toBeTypeOf("function"));
    mock.closeTab();
    release({ kind: "reportPlayback", ok: true, command: { id: 1, action: "pause", documentId: DOCUMENT } });
    await Promise.resolve();
    expect(await mock.ask({ type: "STATUS" })).toMatchObject({ error: "BrowserClosed", granted: [] });
    expect(await mock.ask({ type: "SESSION_STATUS" })).toMatchObject({ tabId: null, media: null });
    expect(mock.storage.has("companionTab")).toBe(false);
    expect(mock.scriptCalls.filter((c) => c.func?.name === "applyMediaCommand")).toEqual([]);
    expect((await mock.ask({ type: "BEGIN" })).phase).toBe("READY");
  });

  it("requires a new pairing after the desktop restarts without restoring the stored tab", async () => {
    const { text } = urlCharSecret();
    await startWorker({ nativeReply: handshakeReply(text) });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    await mock.ask({ type: "USE_ACTIVE_TAB" });
    const stored = mock.storage;
    vi.resetModules();
    await startWorker({
      nativeReply: (message) => message.kind === "handshake"
        ? handshakeReply(text)(message)
        : { kind: message.kind, ok: false, error: "NotPaired" },
    }, stored);
    expect((await mock.ask({ type: "BEGIN" })).phase).toBe("NEEDS_PAIRING");
    expect((await mock.ask({ type: "SESSION_STATUS" })).tabId).toBeNull();
    expect(stored.has("companionTab")).toBe(false);
    expect(stored.has("companionSecret")).toBe(false);
    expect((await mock.ask({ type: "PAIR", code: "ABCD2345" })).phase).toBe("READY");
  });

  it("keeps a second browser profile unpaired until its own explicit code entry", async () => {
    const { text } = urlCharSecret();
    await startWorker({ nativeReply: handshakeReply(text) });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    const firstProfile = mock.storage;
    expect(firstProfile.has("companionSecret")).toBe(true);
    vi.resetModules();
    await startWorker({ nativeReply: handshakeReply(text) }, new Map());
    expect((await mock.ask({ type: "BEGIN" })).phase).toBe("NEEDS_PAIRING");
    expect(await mock.ask({ type: "USE_ACTIVE_TAB" })).toMatchObject({ error: "NotPaired" });
    expect(mock.scriptCalls).toHaveLength(0);
    expect(mock.sent).toHaveLength(0);
    expect((await mock.ask({ type: "PAIR", code: "WXYZ6789" })).phase).toBe("READY");
    expect(mock.storage).not.toBe(firstProfile);
  });

  it("observes a new title in the same document without operating its player", async () => {
    const { text } = urlCharSecret();
    let url = PROVIDER_URL;
    const next = "https://www.youtube.com/watch?v=abcdefghijk";
    await startWorker({
      tabUrl: () => url,
      scripting: (request) => request.func?.name === "probeMedia"
        ? [{ result: { ok: true, documentId: DOCUMENT, url, count: 0 } }]
        : [{ result: { ok: true } }],
      nativeReply: (message) => message.kind === "handshake"
        ? handshakeReply(text)(message)
        : { kind: message.kind, ok: true },
    });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    await mock.ask({ type: "USE_ACTIVE_TAB" });
    await vi.waitFor(() => expect(mock.sent.some(({ message }) => message.kind === "reportPlayback")).toBe(true));
    url = next;
    mock.updateTab(next);
    await vi.waitFor(async () => expect((await mock.ask({ type: "STATUS" })).error).toBe("TabChanged"));
    const notices = mock.sent.map(({ message }) => message).filter((message) => message.url === next);
    expect(notices.map(({ kind }) => kind)).toEqual(["identifyTab"]);
    expect(mock.scriptCalls.filter((c) => c.func?.name === "applyMediaCommand")).toEqual([]);
    expect(mock.storage.has("companionTab")).toBe(false);
  });

  it("stepping back forgets the selection, but opening the popup by itself does not restart it", async () => {
    const { text } = urlCharSecret();
    await startWorker({ nativeReply: handshakeReply(text) });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    await mock.ask({ type: "USE_ACTIVE_TAB" });
    expect((await mock.ask({ type: "BEGIN" })).phase).toBe("ACTIVE");
    expect(mock.sent.filter(({ message }) => message.kind === "identifyTab")).toHaveLength(1);
    expect((await mock.ask({ type: "BACK" })).phase).toBe("READY");
    expect(mock.storage.has("companionTab")).toBe(false);
    expect((await mock.ask({ type: "BEGIN" })).phase).toBe("READY");
  });

  it("requires explicit selection after a browser restart reuses the same tab and URL with another document", async () => {
    const { text } = urlCharSecret();
    await startWorker({ nativeReply: handshakeReply(text) });
    await mock.ask({ type: "PAIR", code: "ABCD2345" });
    expect((await mock.ask({ type: "USE_ACTIVE_TAB" })).phase).toBe("ACTIVE");
    const saved = mock.storage;
    expect(saved.get("companionTab").documentId).toBe(DOCUMENT);

    vi.resetModules();
    await startWorker({
      nativeReply: (message) => ({ kind: message.kind, ok: true }),
      scripting: () => [{ result: { ok: true, documentId: "replacement-document", url: PROVIDER_URL } }],
    }, saved);
    expect((await mock.ask({ type: "BEGIN" })).phase).toBe("READY");
    expect(mock.sent).toHaveLength(0);
    expect(saved.has("companionTab")).toBe(false);
    expect((await mock.ask({ type: "USE_ACTIVE_TAB" })).phase).toBe("ACTIVE");
    expect(saved.get("companionTab").documentId).toBe("replacement-document");
  });

  it("refuses a stored key that is not 32 bytes instead of resurrecting a session", async () => {
    const storage = new Map([
      ["companionSecret", "not-a-key"],
      ["companionProtocol", PROTOCOL_VERSION],
      ["companionSequence", 9],
    ]);
    await startWorker({ nativeReply: handshakeReply("irrelevant") }, storage);
    const begun = await mock.ask({ type: "BEGIN" });
    expect(begun.ok).toBe(true);
    expect(begun.phase).toBe("NEEDS_PAIRING");
  });

  it("answers a message whose handler throws instead of closing the port", async () => {
    const { text } = urlCharSecret();
    await startWorker({
      nativeReply: handshakeReply(text),
      storageWrite() {
        throw new Error("quota exceeded");
      },
    });
    const reply = await mock.ask({ type: "PAIR", code: "ABCD2345" });
    expect(reply.ok).toBe(false);
    expect(reply.error).toBe("MalformedFrame");
    expect(typeof reply.guidance).toBe("string");
  });

  it("binds to the browser namespace the host provides, not only chrome", async () => {
    // Safari and polyfilled builds expose the same API as `browser`. The worker
    // must take whichever exists, so a stub is set on `browser` and `chrome` is
    // deliberately left undefined.
    const { text } = urlCharSecret();
    mock = chromeStub({ nativeReply: handshakeReply(text) });
    vi.stubGlobal("browser", mock.chrome);
    await import("./background.js");
    const reply = await mock.ask({ type: "PAIR", code: "ABCD2345" });
    expect(reply.ok).toBe(true);
    expect(reply.phase).toBe("READY");
    expect(mock.sent[0].host).toBe("desktop.movieparty.companion");
  });
});

import { readFileSync } from "node:fs";
import vm from "node:vm";
import { afterEach, describe, expect, it, vi } from "vitest";
import { intersects } from "./visibility";
import { acceptsMessage, contextKey, youtubeError, type PlayerEvent } from "./types";
import { observationPump } from "./observationPump";
const source = readFileSync(new URL("./bridge.js", import.meta.url), "utf8");
function harness({ autoStart = true, constructorThrows = false } = {}) {
  const messages: Record<string, unknown>[] = [],
    listeners: Record<string, (e: unknown) => unknown> = {};
  let state = 2,
    position = 1,
    playingAt: number | null = null,
    video = "abcdefghijk",
    destroyed = false,
    blocked = false;
  const parent = { postMessage: (m: Record<string, unknown>) => messages.push(m) };
  let events: Record<string, (e?: { data: number }) => void> = {};
  let playerOptions: Record<string, unknown> | null = null;
  const api = {
    getVideoUrl: () => "https://www.youtube.com/watch?v=" + video,
    getDuration: () => 90,
    getCurrentTime: () => position + (playingAt === null ? 0 : (Date.now() - playingAt) / 1000),
    getVideoLoadedFraction: () => 0.8,
    getPlayerState: () => state,
    pauseVideo: vi.fn(() => {
      position = api.getCurrentTime();
      playingAt = null;
      state = 2;
    }),
    playVideo: vi.fn(() => {
      if (!blocked) {
        state = 1;
        playingAt = Date.now();
      }
    }),
    seekTo: vi.fn((n: number) => {
      position = n;
      if (playingAt !== null) playingAt = Date.now();
    }),
    cueVideoById: vi.fn(),
    destroy: vi.fn(() => {
      destroyed = true;
    }),
  };
  const window: {
    YT: unknown;
    onYouTubeIframeAPIReady?: () => void;
    addEventListener: (n: string, f: (e: unknown) => unknown) => void;
  } = {
    YT: {
      Player: function (_id: string, options: { events: typeof events }) {
        if (constructorThrows) throw new Error("fixture constructor refused");
        playerOptions = options;
        events = options.events;
        return api;
      },
    },
    addEventListener: (n, f) => {
      listeners[n] = f;
    },
  };
  const script: { onerror?: () => void } = {};
  vm.runInNewContext(source, {
    window,
    parent,
    location: {
      hash: "#video=abcdefghijk&lease=lease&parent=http%3A%2F%2Flocalhost%3A1420",
      origin: "http://127.0.0.1:1234",
    },
    URL,
    URLSearchParams,
    Date,
    Promise,
    Number,
    Math,
    setTimeout,
    clearTimeout,
    setInterval,
    clearInterval,
    document: { createElement: () => script, head: { appendChild: vi.fn() } },
    fetch: () =>
      Promise.resolve({
        ok: true,
        json: () =>
          Promise.resolve({
            title: "Real API fixture",
            author_name: "Channel",
            thumbnail_url: "https://i.ytimg.com/vi/abcdefghijk/hqdefault.jpg",
          }),
      }),
  });
  const startApi = () => window.onYouTubeIframeAPIReady?.();
  const ready = () => events.onReady?.();
  if (autoStart) {
    startApi();
    ready();
  }
  const send = (data: object, origin = "http://localhost:1420", sender: unknown = parent) => {
    const cmd = data as {type?: string; serial?: number};
    const defaults = cmd.type === "command" ? {command_id: "fixture-" + String(cmd.serial), expires_at_ms: Date.now() + 5000} : {};
    return listeners.message?.({ source: sender, origin, data: { lease: "lease", ...defaults, ...data } });
  };
  return {
    messages,
    api,
    get events() { return events; },
    get playerOptions() { return playerOptions; },
    startApi,
    ready,
    scriptFailure: () => script.onerror?.(),
    send,
    setVideo: (id: string) => { video = id; },
    setState: (s: number) => {
      position = api.getCurrentTime();
      playingAt = s === 1 ? Date.now() : null;
      state = s;
      events.onStateChange?.({ data: s });
    },
    block: () => {
      blocked = true;
      events.onAutoplayBlocked?.();
    },
    get destroyed() {
      return destroyed;
    },
  };
}
afterEach(() => vi.useRealTimers());
describe("official YouTube bridge", () => {
  it("keeps overlays outside the official player rectangle", () => {
    const a = { left: 0, right: 480, top: 0, bottom: 270 };
    expect(intersects(a, { left: 480, right: 700, top: 0, bottom: 200 })).toBe(false);
    expect(intersects(a, { left: 450, right: 700, top: 0, bottom: 200 })).toBe(true);
  });
  it("M36C replays a terminal timeout after a lost IPC receipt without applying the player command", () => {
    vi.useFakeTimers();
    const h = harness();
    const cmd = { type: "command", serial: 3, generation: 1, operation_id: "seed-3", action: "PLAY", target_ms: 1000, expires_at_ms: Date.now() - 1 };
    h.send({ type: "visible", visible: true });
    void h.send(cmd); h.messages.splice(0);
    void h.send(cmd);
    expect(h.messages.at(-1)?.result).toMatchObject({ serial: 3, outcome: "TIMED_OUT" });
    expect(h.api.playVideo).not.toHaveBeenCalled();
  });
  it("M36C refuses a seek after renderer/sleep deadline rather than moving a recovered player", () => {
    vi.useFakeTimers(); const h = harness();
    h.send({ type: "visible", visible: true });
    void h.send({ type: "command", serial: 4, generation: 1, operation_id: "seed-4", action: "SEEK", target_ms: 55800, expires_at_ms: Date.now() - 5000 });
    expect(h.api.seekTo).not.toHaveBeenCalled();
    expect(h.messages.at(-1)?.result).toMatchObject({ serial: 4, outcome: "TIMED_OUT" });
  });
  it("M36C visibility interruption settles rather than silently losing the pending command", async () => {
    vi.useFakeTimers(); const h = harness();
    h.send({ type: "visible", visible: true });
    void h.send({ type: "command", serial: 5, generation: 1, operation_id: "seed-5", action: "PLAY", target_ms: 1000, expires_at_ms: Date.now() + 5000 });
    h.send({ type: "visible", visible: false });
    await vi.advanceTimersByTimeAsync(350);
    expect(h.messages.at(-1)?.result).toMatchObject({ serial: 5, outcome: "CANCELLED" });
    expect(h.api.playVideo).toHaveBeenCalledTimes(1);
  });
  it("a rejected seek never reports success", async () => {
    vi.useFakeTimers();
    const h = harness();
    h.api.seekTo.mockImplementation(() => undefined);
    void h.send({ type: "command", serial: 1, action: "SEEK", target_ms: 50000 });
    await vi.advanceTimersByTimeAsync(2700);
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "REJECTED" });
  });
  it("does not operate on an unrelated title or settle a changed video", async () => {
    vi.useFakeTimers(); const h = harness();
    h.send({ type: "visible", visible: true });
    h.setVideo("wrongvideo1");
    void h.send({ type: "command", serial: 1, action: "SEEK", target_ms: 5000 });
    expect(h.api.seekTo).not.toHaveBeenCalled();
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "REJECTED" });
    h.setVideo("abcdefghijk");
    void h.send({ type: "command", serial: 2, action: "PLAY", target_ms: 1000 });
    h.setVideo("wrongvideo1");
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({ videoId: "wrongvideo1", playable: false, result: { outcome: "REJECTED" } });
  });
  it("one position jump is not sustained playback; a changed timeline cannot settle", async () => {
    vi.useFakeTimers(); const h = harness();
    h.send({ type: "visible", visible: true });
    h.api.getCurrentTime = () => 1.1;
    void h.send({ type: "command", serial: 1, action: "PLAY", target_ms: 1000 });
    await vi.advanceTimersByTimeAsync(2500);
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "REJECTED" });
    void h.send({ type: "command", serial: 2, action: "SEEK", target_ms: 1000 });
    h.api.getDuration = () => 20;
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "REJECTED" });
  });
  it("cued content is not playback ready and real metadata is forwarded", async () => {
    vi.useFakeTimers();
    const h = harness();
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({
      videoId: "abcdefghijk",
      playable: false,
      metadata: { channel: "Channel" },
    });
    h.send({ type: "visible", visible: true });
    h.setState(1);
    expect(h.messages.at(-1)).toMatchObject({ playable: false });
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({ playable: true, player: { ready_state: 4 } });
  });
  it("a fresh cue of the same video requires newly observed playback", async () => {
    vi.useFakeTimers();
    const h = harness();
    h.send({ type: "visible", visible: true });
    h.setState(1);
    await vi.advanceTimersByTimeAsync(300);
    h.setState(2);
    expect(h.messages.at(-1)).toMatchObject({ playable: true });
    h.setState(5);
    h.setState(2);
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({ playable: false });
    h.setState(1);
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({ playable: true });
  });

  it.each([101, 150, 153, 100, 5])("reports embed error %s", (code) => {
    vi.useFakeTimers();
    const h = harness();
    h.events.onError?.({ data: code });
    expect(h.messages.at(-1)?.error).toBe(code);
    expect(youtubeError(code)).toBeTruthy();
    h.send({ type: "dispose" });
  });
  it("does not become playable on a periodic observation after YouTube refuses playback", async () => {
    vi.useFakeTimers();
    const h = harness();
    h.send({ type: "visible", visible: true });
    h.setState(1);
    await vi.advanceTimersByTimeAsync(300);
    h.setState(2);
    expect(h.messages.at(-1)).toMatchObject({ playable: true });
    h.events.onError?.({ data: 150 });
    await vi.advanceTimersByTimeAsync(600);
    expect(h.messages.at(-1)).toMatchObject({ playable: false, error: 150 });
  });
  it.each([2, 100, 101, 150, 153])("a terminal provider refusal %s cannot be cleared by a same-title PLAYING event", async (code) => {
    vi.useFakeTimers();
    const h = harness();
    h.send({ type: "visible", visible: true });
    h.events.onError?.({ data: code });
    h.setState(1); // delayed/stray callback from this same, now-refused lease
    await vi.advanceTimersByTimeAsync(900);
    expect(h.messages.at(-1)).toMatchObject({ error: code, playable: false, player: { ready_state: 2 } });
    void h.send({ type: "command", serial: 1, action: "PLAY", target_ms: 5000 });
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "REJECTED" });
    expect(h.api.playVideo).not.toHaveBeenCalled();
    expect(h.api.seekTo).not.toHaveBeenCalled();
    h.events.onError?.({ data: 5 });
    expect(h.messages.at(-1)?.error).toBe(code); // do not mask explicit refusal
  });
  it.each([-1, 65536, 999, 1000, 1001, 1002, 0.5])("unrecognized official callback %s cannot spoof the local recovery diagnostics", async (code) => {
    vi.useFakeTimers(); const h = harness(); h.send({ type: "visible", visible: true });
    h.events.onError?.({ data: code }); h.setState(1); await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({ error: 1002, playable: false });
  });
  it("unknown malformed official error remains visible and cannot be reopened by a stray state", async () => {
    vi.useFakeTimers(); const h = harness(); h.send({ type: "visible", visible: true });
    h.events.onError?.(); h.setState(1); await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({ error: 1002, playable: false });
    expect(youtubeError(1002)).toContain("unrecognized playback error");
  });
  it("uses only documented visible official controls and the real wrapper/app identity", () => {
    vi.useFakeTimers(); const h = harness();
    expect(h.playerOptions).toMatchObject({ videoId: "abcdefghijk", width: "100%", height: "100%",
      playerVars: { autoplay: 0, controls: 1, fs: 0, playsinline: 1,
        origin: "http://127.0.0.1:1234", widget_referrer: "https://app.movieparty.desktop" } });
    expect(h.api.playVideo).not.toHaveBeenCalled();
    expect(h.api.seekTo).not.toHaveBeenCalled();
  });
  it("a terminal denial before ready does not cue the refused title again", () => {
    vi.useFakeTimers(); const h = harness({ autoStart: false });
    h.startApi(); h.events.onError?.({ data: 150 }); h.ready();
    expect(h.api.cueVideoById).not.toHaveBeenCalled();
    expect(h.messages.at(-1)).toMatchObject({ error: 150, playable: false });
  });
  it("terminal provider refusal immediately retires an in-flight official command", async () => {
    vi.useFakeTimers(); const h = harness(); h.send({ type: "visible", visible: true });
    void h.send({ type: "command", serial: 1, action: "PLAY", target_ms: 1000 });
    h.events.onError?.({ data: 153 });
    expect(h.messages.at(-1)).toMatchObject({ error: 153, playable: false, result: { outcome: "REJECTED" } });
    h.setState(1); await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({ error: 153, playable: false, result: { outcome: "REJECTED" } });
  });
  it("disposing an owned player attempts destroy even if pause fails", () => {
    vi.useFakeTimers(); const h = harness();
    h.api.pauseVideo.mockImplementation(() => { throw new Error("fixture pause failure"); });
    h.send({ type: "dispose" });
    expect(h.destroyed).toBe(true);
  });
  it("normal official HTML5 error recovery still needs fresh matching advancement", async () => {
    vi.useFakeTimers(); const h = harness(); h.send({ type: "visible", visible: true });
    h.events.onError?.({data:5}); h.setState(1);
    expect(h.messages.at(-1)).toMatchObject({playable:false});
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({playable:true});
  });
  it("ignores forged origins, senders and duplicate commands", async () => {
    vi.useFakeTimers();
    const h = harness();
    h.send({ type: "visible", visible: true });
    const cmd = {
      type: "command",
      serial: 1,
      action: "PLAY",
      target_ms: 1000,
      expires_at_ms: Date.now() + 500,
    };
    h.send(cmd, "https://evil.test");
    h.send(cmd, undefined, {});
    expect(h.api.playVideo).not.toHaveBeenCalled();
    void h.send(cmd);
    await vi.advanceTimersByTimeAsync(300);
    const firstReceipt = h.messages.at(-1)?.result;
    expect(firstReceipt).toMatchObject({
      serial: 1,
      command_id: "fixture-1",
      outcome: "APPLIED",
    });
    h.messages.splice(0); // First terminal result was lost before the IPC consumer saw it.
    void h.send(cmd);
    expect(h.api.playVideo).toHaveBeenCalledTimes(1);
    expect(h.messages.at(-1)?.result).toEqual(firstReceipt);
  });
  it("rejects an expired synchronized play", () => {
    vi.useFakeTimers();
    const h = harness();
    h.send({ type: "visible", visible: true });
    void h.send({
      type: "command",
      serial: 1,
      action: "PLAY",
      target_ms: 1000,
      expires_at_ms: Date.now() - 1,
    });
    expect(h.api.playVideo).not.toHaveBeenCalled();
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "TIMED_OUT" });
  });
  it("reports autoplay blocking without pretending to play", () => {
    vi.useFakeTimers();
    const h = harness();
    h.block();
    expect(h.messages.at(-1)?.error).toBe(1000);
  });
  it("retains a script failure across coalesced IPC observations until a successful official cue", async () => {
    vi.useFakeTimers();
    const h = harness({autoStart: false});
    await vi.advanceTimersByTimeAsync(300);
    let release = () => {};
    const first = new Promise<void>((resolve) => { release = resolve; });
    const got: PlayerEvent[] = [];
    const pump = observationPump(async (event) => {
      got.push(event);
      if (got.length === 1) await first;
    }, () => null);
    const publish = () => { pump.add(h.messages.at(-1) as unknown as PlayerEvent); };
    publish();
    h.scriptFailure();
    publish();
    await vi.advanceTimersByTimeAsync(600);
    publish();
    release();
    await vi.advanceTimersByTimeAsync(1);
    expect(got.at(-1)).toMatchObject({error: 1001, playable: false});
    expect(pump.pending()).toBe(0);
    h.startApi();
    h.ready();
    expect(h.messages.at(-1)).not.toHaveProperty("error");
    expect(h.messages.at(-1)).toMatchObject({playable: false});
    expect(h.api.cueVideoById).toHaveBeenCalledExactlyOnceWith("abcdefghijk");
    expect(h.api.playVideo).not.toHaveBeenCalled();
  });
  it("reports and retains startup deadline failure even when player getters throw", async () => {
    vi.useFakeTimers();
    const h = harness({autoStart: false});
    h.startApi();
    h.api.getDuration = () => { throw new Error("fixture incomplete API"); };
    await vi.advanceTimersByTimeAsync(15_600);
    expect(h.messages.at(-1)).toMatchObject({
      error: 1001, playable: false, player: {ready_state: 2, duration_ms: 0},
    });
    h.api.getDuration = () => 90;
    h.ready();
    expect(h.messages.at(-1)).not.toHaveProperty("error");
    expect(h.messages.at(-1)).toMatchObject({playable: false});
  });
  it("a synchronous construction failure immediately reports the local load error", async () => {
    vi.useFakeTimers();
    const h = harness({autoStart: false, constructorThrows: true});
    expect(() => h.startApi()).not.toThrow();
    expect(h.messages.at(-1)).toMatchObject({error: 1001, playable: false});
    await vi.advanceTimersByTimeAsync(600);
    expect(h.messages.at(-1)).toMatchObject({error: 1001, playable: false});
  });
  it("failed cue does not silently clear startup failure; a later successful cue recovers", async () => {
    vi.useFakeTimers();
    const h = harness({autoStart: false});
    h.startApi();
    h.api.cueVideoById.mockImplementation(() => { throw new Error("fixture cue failed"); });
    expect(() => h.ready()).not.toThrow();
    expect(h.messages.at(-1)).toMatchObject({error: 1001, playable: false});
    await vi.advanceTimersByTimeAsync(600);
    expect(h.messages.at(-1)).toMatchObject({error: 1001, playable: false});
    h.api.cueVideoById.mockImplementation(() => undefined);
    h.ready();
    expect(h.messages.at(-1)).not.toHaveProperty("error");
    expect(h.messages.at(-1)).toMatchObject({playable: false});
  });
  it("startup failure cannot overwrite an explicit official provider denial", async () => {
    vi.useFakeTimers();
    const h = harness({autoStart: false});
    h.startApi();
    h.events.onError?.({data: 150});
    const n = h.messages.length;
    h.scriptFailure();
    await vi.advanceTimersByTimeAsync(15_600);
    expect(h.messages.slice(n).length).toBeGreaterThan(0);
    expect(h.messages.slice(n).every((event) => event.error === 150 && !event.playable)).toBe(true);
    h.ready();
    expect(h.messages.at(-1)).toMatchObject({error: 150, playable: false});
  });
  it("gesture refusal invalidates old readiness and survives heartbeats until fresh matching advancement", async () => {
    vi.useFakeTimers();
    const h = harness();
    h.send({type: "visible", visible: true});
    h.setState(1);
    await vi.advanceTimersByTimeAsync(300);
    h.setState(2);
    expect(h.messages.at(-1)).toMatchObject({playable: true});
    h.block();
    expect(h.messages.at(-1)).toMatchObject({error: 1000, playable: false, player: {ready_state: 2}});
    await vi.advanceTimersByTimeAsync(600);
    expect(h.messages.at(-1)).toMatchObject({error: 1000, playable: false});
    h.setVideo("wrongvideo1");
    h.setState(1);
    await vi.advanceTimersByTimeAsync(600);
    expect(h.messages.at(-1)).toMatchObject({error: 1000, playable: false});
    h.setVideo("abcdefghijk");
    h.setState(1);
    expect(h.messages.at(-1)).toMatchObject({error: 1000, playable: false});
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)).toMatchObject({playable: true, player: {ready_state: 4}});
    expect(h.messages.at(-1)).not.toHaveProperty("error");
    expect(h.api.playVideo).not.toHaveBeenCalled();
  });
  it("a live edge plays without seeking and refuses seeks honestly", async () => {
    vi.useFakeTimers();
    const h = harness();
    h.api.getDuration = () => 0;
    h.send({ type: "visible", visible: true });
    void h.send({
      type: "command",
      serial: 1,
      action: "PLAY",
      target_ms: 90_000,
      expires_at_ms: Date.now() + 5000,
    });
    await vi.advanceTimersByTimeAsync(400);
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "APPLIED" });
    expect(h.api.seekTo).not.toHaveBeenCalled();
    void h.send({
      type: "command",
      serial: 2,
      action: "SEEK",
      target_ms: 90_000,
      expires_at_ms: Date.now() + 5000,
    });
    await vi.advanceTimersByTimeAsync(400);
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "REJECTED" });
    expect(h.api.seekTo).not.toHaveBeenCalled();
  });
  it("ad playback is forwarded and commands ride the official player only", () => {
    vi.useFakeTimers();
    const h = harness();
    h.send({ type: "visible", visible: true });
    h.setState(1);
    h.setState(5);
    expect(h.messages.at(-1)).toMatchObject({ playable: false, player: { paused: true } });
    expect(h.api.pauseVideo).not.toHaveBeenCalled();
    expect(h.api.playVideo).not.toHaveBeenCalled();
  });
  it("repeated hidden visibility updates do not cancel verified recovery pause", async () => {
    vi.useFakeTimers();
    const h = harness();
    h.send({ type: "visible", visible: true });
    h.setState(1);
    h.send({ type: "visible", visible: false });
    void h.send({ type: "command", serial: 1, action: "PAUSE", target_ms: 1000 });
    await vi.advanceTimersByTimeAsync(100);
    h.send({ type: "visible", visible: false });
    await vi.advanceTimersByTimeAsync(300);
    expect(h.messages.at(-1)?.result).toMatchObject({ outcome: "APPLIED" });
  });
  it("hiding pauses and disposal destroys the only player and stops events", async () => {
    vi.useFakeTimers();
    const h = harness();
    h.send({ type: "visible", visible: true });
    h.send({ type: "visible", visible: false });
    expect(h.api.pauseVideo).toHaveBeenCalled();
    h.send({ type: "dispose" });
    expect(h.destroyed).toBe(true);
    const n = h.messages.length;
    await vi.advanceTimersByTimeAsync(20000);
    expect(h.messages).toHaveLength(n);
  });
  it("validates iframe identity, lease and monotonic event sequence", () => {
    const frame = {} as Window;
    const event = {
      source: frame,
      origin: "http://127.0.0.1:123",
      data: { type: "movieparty-youtube", lease: "x", seq: 2, player: {} },
    } as MessageEvent;
    expect(acceptsMessage(event, frame, event.origin, "x", 1)).toBe(true);
    expect(acceptsMessage(event, frame, event.origin, "x", 2)).toBe(false);
    expect(acceptsMessage(event, frame, event.origin, "old", 1)).toBe(false);
    expect(acceptsMessage(event, {} as Window, event.origin, "x", 1)).toBe(false);
    expect(contextKey({ state_epoch: "room", host_sequence: 2, content_revision: 3 })).toBe(
      "room:2:3",
    );
  });
});

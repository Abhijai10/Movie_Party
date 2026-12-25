// Test-only harness for the phone remote's shipped script.
//
// The page (src-tauri/mobile-web/app.js) is plain JavaScript with no module
// boundary and no DOM library is installed, so the only way to exercise its
// runtime behaviour without launching a browser is to execute the real file
// against a synthetic DOM, a fake fetch whose responses the test resolves in
// whatever order it wants, and timers the test ticks by hand.
//
// Nothing here is imported by the app.

export interface Deferred<T> {
  promise: Promise<T>;
  resolve: (value: T) => void;
  reject: (reason?: unknown) => void;
}

export function deferred<T>(): Deferred<T> {
  const box: { resolve: (value: T) => void; reject: (reason?: unknown) => void } = {
    resolve: () => undefined,
    reject: () => undefined,
  };
  const promise = new Promise<T>((resolve, reject) => {
    box.resolve = resolve;
    box.reject = reject;
  });
  return {
    promise,
    resolve: (value) => {
      box.resolve(value);
    },
    reject: (reason) => {
      box.reject(reason);
    },
  };
}

export interface FakeEvent {
  type: string;
  target: FakeNode | null;
  preventDefault: () => void;
}

export class FakeNode {
  readonly style: Record<string, string> = {};
  id = "";
  className = "";
  hidden = false;
  disabled = false;
  value = "";
  placeholder = "";
  type = "";
  scrollTop = 0;
  scrollHeight = 0;

  clientHeight = 0;

  private readonly tagName: string;
  private readonly textNode: boolean;
  private readonly attributes = new Map<string, string>();
  private readonly children: FakeNode[] = [];
  private readonly listeners = new Map<string, Array<(event: FakeEvent) => void>>();
  private ownText: string;

  constructor(tagName: string, options: { text?: string; textNode?: boolean } = {}) {
    this.tagName = tagName;
    this.textNode = options.textNode ?? false;
    this.ownText = options.text ?? "";
  }

  get nodeName(): string {
    return this.tagName;
  }

  get isTextNode(): boolean {
    return this.textNode;
  }

  get textContent(): string {
    return this.ownText + this.children.map((child) => child.textContent).join("");
  }

  set textContent(value: string) {
    this.children.length = 0;
    this.ownText = value;
  }

  get innerHTML(): string {
    return this.textContent;
  }

  set innerHTML(value: string) {
    this.textContent = value;
  }

  appendChild<T extends FakeNode>(child: T): T {
    this.children.push(child);
    return child;
  }

  setAttribute(name: string, value: string): void {
    this.attributes.set(name, value);
  }

  getAttribute(name: string): string | null {
    return this.attributes.get(name) ?? null;
  }

  removeAttribute(name: string): void {
    this.attributes.delete(name);
  }

  hasAttribute(name: string): boolean {
    return this.attributes.has(name);
  }

  addEventListener(type: string, handler: (event: FakeEvent) => void): void {
    const handlers = this.listeners.get(type) ?? [];
    handlers.push(handler);
    this.listeners.set(type, handlers);
  }

  findDescendant(predicate: (node: FakeNode) => boolean): FakeNode | undefined {
    for (const child of this.children) {
      if (predicate(child)) return child;
      const nested = child.findDescendant(predicate);
      if (nested) return nested;
    }
    return undefined;
  }

  dispatch(type: string): void {
    const event: FakeEvent = { type, target: this, preventDefault: () => undefined };
    for (const handler of this.listeners.get(type) ?? []) handler(event);
  }
}

export class FakeDocument {
  readyState = "complete";
  readonly documentElement = new FakeNode("html");
  visibilityState: "visible" | "hidden" = "visible";

  private readonly elements = new Map<string, FakeNode>();
  private readonly bar = new FakeNode("header");
  private readonly listeners = new Map<string, Array<(event: FakeEvent) => void>>();

  constructor(html: string) {
    this.bar.className = "remote__bar";
    for (const match of html.matchAll(/id="([^"]+)"/g)) {
      const id = match[1];
      if (!id) continue;
      const node = new FakeNode("div");
      node.id = id;
      this.elements.set(id, node);
    }
  }

  getElementById(id: string): FakeNode | null {
    return this.elements.get(id) ?? null;
  }

  querySelector(selector: string): FakeNode | null {
    return selector === ".remote__bar" ? this.bar : null;
  }

  createElement(tagName: string): FakeNode {
    return new FakeNode(tagName);
  }

  createTextNode(text: string): FakeNode {
    return new FakeNode("#text", { text, textNode: true });
  }

  addEventListener(type: string, handler: (event: FakeEvent) => void): void {
    const handlers = this.listeners.get(type) ?? [];
    handlers.push(handler);
    this.listeners.set(type, handlers);
  }

  dispatch(type: string): void {
    const event: FakeEvent = { type, target: null, preventDefault: () => undefined };
    for (const handler of this.listeners.get(type) ?? []) handler(event);
  }

  /** The element for an id the shipped page uses; throws so a typo cannot pass. */
  element(id: string): FakeNode {
    const node = this.elements.get(id);
    if (!node) throw new Error(`the page has no element #${id}`);
    return node;
  }
}

export class FakeStorage {
  private readonly items = new Map<string, string>();

  getItem(key: string): string | null {
    return this.items.get(key) ?? null;
  }

  setItem(key: string, value: string): void {
    this.items.set(key, value);
  }

  removeItem(key: string): void {
    this.items.delete(key);
  }
}

export class FakeTimers {
  private nextId = 1;
  private readonly timeouts = new Map<number, () => void>();
  private readonly intervals = new Map<number, () => void>();

  setTimeout = (handler: () => void): number => {
    const id = this.nextId++;
    this.timeouts.set(id, handler);
    return id;
  };

  clearTimeout = (id: number): void => {
    this.timeouts.delete(id);
  };

  setInterval = (handler: () => void): number => {
    const id = this.nextId++;
    this.intervals.set(id, handler);
    return id;
  };

  clearInterval = (id: number): void => {
    this.intervals.delete(id);
  };

  tickIntervals(): void {
    for (const handler of [...this.intervals.values()]) handler();
  }

  runTimeouts(): void {
    const due = [...this.timeouts.values()];
    this.timeouts.clear();
    for (const handler of due) handler();
  }

  intervalCount(): number {
    return this.intervals.size;
  }

  pendingTimeouts(): number {
    return this.timeouts.size;
  }
}

export interface FetchInit {
  method?: string;
  headers?: Record<string, string>;
  body?: string;
  signal?: unknown;
}

export interface FakeResponse {
  status: number;
  json: () => Promise<unknown>;
}

export interface FetchCall {
  path: string;
  init: FetchInit | undefined;
  body: () => string | undefined;
  respond: (status: number, payload: unknown) => Promise<void>;
  fail: (reason?: unknown) => Promise<void>;
}

export class FakeFetch {
  readonly calls: FetchCall[] = [];

  fetch = (path: string, init?: FetchInit): Promise<FakeResponse> => {
    const answer = deferred<FakeResponse>();
    const call: FetchCall = {
      path,
      init,
      body: () => init?.body,
      respond: (status, payload) => {
        answer.resolve({ status, json: () => Promise.resolve(payload) });
        return Promise.resolve();
      },
      fail: (reason) => {
        answer.reject(reason ?? new Error("network down"));
        return Promise.resolve();
      },
    };
    this.calls.push(call);
    return answer.promise;
  };
}

export interface RemoteState {
  token: string | null;
  deviceId: string | null;
  deviceName: string;
  view: unknown;
  timer: number | null;
  busy: boolean;
  epoch: number;
  viewAt: number;
  pollSeq: number;
  settledSeq: number;
  queue: Promise<unknown>;
}

export interface RemoteApi {
  boot: () => void;
  wire: () => void;
  renderRoom: (view: unknown) => void;
  show: (screen: string) => void;
  refresh: () => Promise<void>;
  formatTime: (ms: number) => string;
  describePlayback: (playback: unknown, room: unknown) => string;
  state: RemoteState;
}

export interface FakeWindow {
  localStorage: FakeStorage;
  setTimeout: (handler: () => void, ms?: number) => number;
  clearTimeout: (id: number) => void;
  setInterval: (handler: () => void, ms?: number) => number;
  clearInterval: (id: number) => void;
  MOVIE_PARTY_REMOTE_FIXTURE?: boolean;
  MoviePartyRemote?: RemoteApi;
  location: { reload: () => void };
}

export interface RemotePage {
  document: FakeDocument;
  window: FakeWindow;
  calls: FetchCall[];
  /** The n-th request the page made; throws when there is none. */
  call: (index: number) => FetchCall;
  timers: FakeTimers;
  remote: RemoteApi;
  boot: () => void;
  flush: () => Promise<void>;
  element: (id: string) => FakeNode;
  dispatchDocument: (type: string) => void;
  setVisibility: (state: "visible" | "hidden") => void;
  seedCredential: (credential: { token: string; deviceId: string; deviceName?: string }) => void;
  reloads: () => number;
}

class FakeAbortController {
  readonly signal = { aborted: false };

  abort(): void {
    this.signal.aborted = true;
  }
}

/** Executes the shipped page script against the synthetic surface. */
export function loadRemotePage(options: { html: string; script: string }): RemotePage {
  const timers = new FakeTimers();
  const storage = new FakeStorage();
  const document = new FakeDocument(options.html);
  const fetcher = new FakeFetch();
  let reloads = 0;

  const window: FakeWindow = {
    localStorage: storage,
    setTimeout: timers.setTimeout,
    clearTimeout: timers.clearTimeout,
    setInterval: timers.setInterval,
    clearInterval: timers.clearInterval,
    MOVIE_PARTY_REMOTE_FIXTURE: true,
    location: {
      reload: () => {
        reloads += 1;
      },
    },
  };

  // The page under test is plain JavaScript with no module boundary; executing
  // the shipped file is the only way to test its runtime without a browser.
  // eslint-disable-next-line @typescript-eslint/no-implied-eval
  const factory = new Function("window", "document", "fetch", "AbortController", options.script) as (
    win: FakeWindow,
    doc: FakeDocument,
    fetch: (path: string, init?: FetchInit) => Promise<FakeResponse>,
    AbortController: new () => FakeAbortController,
  ) => void;
  factory(window, document, fetcher.fetch, FakeAbortController);

  const remote = window.MoviePartyRemote;
  if (!remote) throw new Error("app.js did not publish window.MoviePartyRemote");

  return {
    document,
    window,
    calls: fetcher.calls,
    call: (index) => {
      const call = fetcher.calls[index];
      if (!call) throw new Error(`the page made no request #${String(index)}`);
      return call;
    },
    timers,
    remote,
    boot: () => {
      remote.boot();
    },
    // Lets every pending promise chain run: fetch resolution, response.json(),
    // the render, and the command queue behind it.
    flush: async () => {
      await new Promise<void>((resolve) => {
        setTimeout(resolve, 0);
      });
    },
    element: (id) => document.element(id),
    dispatchDocument: (type) => {
      document.dispatch(type);
    },
    setVisibility: (value) => {
      document.visibilityState = value;
    },
    seedCredential: (credential) => {
      storage.setItem(
        "movieparty.remote.v1",
        JSON.stringify({
          token: credential.token,
          deviceId: credential.deviceId,
          deviceName: credential.deviceName ?? "",
        }),
      );
    },
    reloads: () => reloads,
  };
}

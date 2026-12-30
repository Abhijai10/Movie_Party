import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import ts from "typescript";
import { describe, expect, it } from "vitest";

// Run the actual component's ordinary timer/interaction callbacks with a
// deterministic monotonic clock and equal-state React bailout. No media,
// backend, browser or external network is involved.
const source = readFileSync(new URL("./CinemaView.tsx", import.meta.url), "utf8");
const ast = ts.createSourceFile("CinemaView.tsx", source, ts.ScriptTarget.ESNext, true, ts.ScriptKind.TSX);
const effects: string[] = [], held: string[] = [], shows: string[] = [], reveals: string[] = [];
const focuses: string[] = [], blurs: string[] = [], keys: string[] = [], shortcuts: string[] = [];
function visit(n: ts.Node) {
  if (ts.isCallExpression(n) && n.expression.getText(ast) === "useEffect"
    && n.arguments[0]?.getText(ast).includes("if (controlsHeld || controlsVisible) showControls()")) {
    effects.push(n.arguments[0].getText(ast));
  }
  if (ts.isVariableDeclaration(n)) {
    const name = n.name.getText(ast), init = n.initializer?.getText(ast);
    if (init != null) {
      if (name === "controlsHeld") held.push(init);
      if (name === "showControls") shows.push(init);
      if (name === "revealControls") reveals.push(init);
      if (name === "handleKeyDown") keys.push(init);
    }
  }
  if (ts.isFunctionDeclaration(n) && n.name?.text === "cinemaShortcut") shortcuts.push(n.getText(ast).replace(/^export /, ""));
  if (ts.isJsxOpeningElement(n) && n.tagName.getText(ast) === "section"
    && n.attributes.properties.some(a => ts.isJsxAttribute(a) && a.name.getText(ast) === "aria-label" && a.initializer?.getText(ast) === '"Movie"')) {
    for (const a of n.attributes.properties) {
      if (!ts.isJsxAttribute(a) || !a.initializer || !ts.isJsxExpression(a.initializer) || !a.initializer.expression) continue;
      if (a.name.getText(ast) === "onFocus") focuses.push(a.initializer.expression.getText(ast));
      if (a.name.getText(ast) === "onBlur") blurs.push(a.initializer.expression.getText(ast));
    }
  }
  ts.forEachChild(n, visit);
}
visit(ast);
function only(rows: string[]): string {
  const first = rows[0];
  if (rows.length !== 1 || first == null) throw new Error("exact Cinema callback fixture no longer uniquely identifies source");
  return first;
}
const extracted = [
  "const controlsHeld=" + only(held),
  "const showControls=" + only(shows),
  "const revealControls=" + only(reveals),
  only(shortcuts),
  "globalThis.hooks={effect:" + only(effects) + ",move:revealControls,focus:" + only(focuses)
    + ",blur:" + only(blurs) + ",key:" + only(keys) + "};",
].join(";\n");
const script = ts.transpileModule(extracted, {
  compilerOptions: { target: ts.ScriptTarget.ES2020, module: ts.ModuleKind.None },
}).outputText;

type KeyInput = {
  key: string; target: null; defaultPrevented: boolean; isComposing: boolean;
  altKey: boolean; ctrlKey: boolean; metaKey: boolean; repeat: boolean;
  preventDefault: () => void;
};
type Callbacks = {
  effect: () => () => void;
  move: () => void;
  focus: () => void;
  blur: () => void;
  key: (event: KeyInput) => void;
};

function fixture(pins: { composing?: boolean; history?: boolean; existingHeldMode?: boolean } = {}) {
  let now = 0, seq = 0, maximumPending = 0, visible = true, focus = false, dirty = false;
  let composing = pins.composing ?? false;
  const history = pins.history ?? false, modeHeld = pins.existingHeldMode ?? false;
  let cleanup: (() => void) | null = null;
  let hooks: Callbacks;
  const tasks = new Map<number, { call: () => void; at: number }>();
  const transitions: { now: number; visible: boolean }[] = [];
  const seeks: number[] = [];
  const controlsDeadline = { current: 0 };
  const controlsTimer = { current: null as number | null };
  function setControlsVisible(next: boolean) {
    if (next === visible) return; // equal-state bailout, as in React
    visible = next; dirty = true; transitions.push({ now, visible });
  }
  function render() {
    cleanup?.();
    dirty = false;
    const context = {
      isComposing: composing, isHistoryOpen: history, isPrivacyMode: modeHeld,
      controlsVisible: visible, controlsDeadline, controlsTimer, setControlsVisible,
      performance: { now: () => now },
      window: {
        setTimeout: (call: () => void, ms: number) => {
          const id = ++seq;
          tasks.set(id, { call, at: now + ms });
          maximumPending = Math.max(maximumPending, tasks.size);
          return id;
        },
        clearTimeout: (id: number) => { tasks.delete(id); },
      },
      document: { activeElement: { closest: () => focus ? {} : null } },
      useCallback: <T,>(fn: T): T => fn,
      prefersReducedMotion: true,
      Element: Object,
      playbackDisabled: false,
      isSocialHiddenMode: false,
      canToggleChat: () => true,
      seek: (delta: number) => { seeks.push(delta); },
      togglePlayback: () => undefined,
      call: { toggle: () => undefined },
      setChatVisibility: () => undefined,
      toggleChatVisibility: () => undefined,
      closedChatOverlay: {},
      openChatManually: () => ({}),
    };
    runInNewContext(script, context, { timeout: 100 });
    hooks = (context as typeof context & { hooks: Callbacks }).hooks;
    cleanup = hooks.effect();
  }
  function settle() {
    for (let i=0;dirty&&i<8;i++) render();
    if (dirty) throw new Error("fixture rerender did not settle");
  }
  function advance(end: number) {
    for (let i=0;i<1_000;i++) {
      const next = [...tasks].filter(([, task]) => task.at <= end).sort((a,b) => a[1].at-b[1].at)[0];
      if (!next) {now=end;return;}
      tasks.delete(next[0]);
      now = next[1].at;
      next[1].call();
      settle();
    }
    throw new Error("fixture timers did not settle");
  }
  render(); settle();
  return {
    advance,
    move: () => { hooks.move(); settle(); },
    key: (key: string) => {
      hooks.key({ key, target: null, defaultPrevented:false, isComposing:false, altKey:false,
        ctrlKey:false, metaKey:false, repeat:false, preventDefault: () => undefined });
      settle();
    },
    focus: () => { focus = true; hooks.focus(); settle(); },
    blur: () => { focus = false; hooks.blur(); settle(); },
    pin: (next: boolean) => { composing = next; render(); settle(); },
    unmount: () => { cleanup?.(); cleanup = null; },
    visible: () => visible, pending: () => tasks.size,
    scheduled: () => seq, maximumPending: () => maximumPending,
    transitions, seeks,
  };
}

describe("Cinema ordinary controls inactivity (actual callback fixture)", () => {
  it("hides at the existing 3.2 s idle deadline, and reappears on fresh movement", () => {
    const f = fixture();
    f.advance(3_199); expect(f.visible()).toBe(true);
    f.advance(3_200); expect(f.visible()).toBe(false);
    f.advance(4_000); f.move(); expect(f.visible()).toBe(true);
    f.advance(7_199); expect(f.visible()).toBe(true);
    f.advance(7_200); expect(f.visible()).toBe(false);
  });

  it("does not hide immediately after recent movement", () => {
    const f = fixture();
    f.advance(3_100); f.move();
    f.advance(3_201); expect(f.visible()).toBe(true);
    f.advance(6_299); expect(f.visible()).toBe(true);
    f.advance(6_300); expect(f.visible()).toBe(false);
  });

  it("keeps at most one outstanding timer despite continuous motion", () => {
    const f = fixture();
    for (let t=200;t<=8_000;t+=200) { f.advance(t); f.move(); }
    expect(f.visible()).toBe(true);
    expect(f.maximumPending()).toBe(1);
    expect(f.scheduled()).toBeLessThan(6);
    f.advance(11_199); expect(f.visible()).toBe(true);
    f.advance(11_200); expect(f.visible()).toBe(false);
  });

  it("rearms for keyboard activity without changing the existing relative seek", () => {
    const f = fixture();
    f.advance(3_100); f.key("ArrowRight");
    expect(f.seeks).toEqual([10_000]);
    f.advance(3_201); expect(f.visible()).toBe(true);
    f.advance(6_300); expect(f.visible()).toBe(false);
  });

  it("keeps the focused dock visible, then rearms after focus leaves", () => {
    const f = fixture();
    f.focus(); f.advance(4_000);
    expect(f.visible()).toBe(true);expect(f.pending()).toBe(0);
    f.blur(); expect(f.pending()).toBe(1);
    f.advance(7_199); expect(f.visible()).toBe(true);
    f.advance(7_200); expect(f.visible()).toBe(false);
  });

  it("preserves all three existing held-controls states, unpin rearm and cancellation", () => {
    for (const heldMode of [{composing:true},{history:true},{existingHeldMode:true}]) {
      const f = fixture(heldMode);
      f.advance(9_000);expect(f.visible()).toBe(true);expect(f.pending()).toBe(0);
    }
    const f = fixture({composing:true});
    f.advance(5_000);f.pin(false);
    f.advance(8_199);expect(f.visible()).toBe(true);
    f.pin(true);expect(f.pending()).toBe(0);
    f.advance(12_000);expect(f.visible()).toBe(true);
    f.pin(false);f.advance(15_200);expect(f.visible()).toBe(false);
  });

  it("unmount cancels only the owned pending timer with no later change", () => {
    const f = fixture();
    f.advance(1_000);f.move();f.unmount();
    expect(f.pending()).toBe(0);
    f.advance(20_000);expect(f.transitions).toEqual([]);
  });
});

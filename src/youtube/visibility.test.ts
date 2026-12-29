import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { messageDue, sameSlotBox, unobscured, singlePlayerSlot, playerSlotBox } from "./visibility";

type Box = { left: number; right: number; top: number; bottom: number };

/** The surfaces the Cinema guard is required to watch. */
const WATCHED = [
  ".camera-card",
  ".chat-compose",
  ".chat-bubble-stack",
  ".reaction-float-layer",
  ".ready-cinema-transition",
  ".lobby-social-dock",
  '[role="dialog"]',
];

const styles = new WeakMap<object, Record<string, string>>();

function rect(box: Box) {
  return { ...box, width: box.right - box.left, height: box.bottom - box.top };
}

function element(
  box: Box,
  opts: { style?: Record<string, string>; parent?: HTMLElement; mounted?: boolean } = {},
): HTMLElement {
  const rects = () => (opts.mounted === false ? [] : [rect(box)]) as unknown as DOMRectList;
  const node = {
    getBoundingClientRect: () => rect(box),
    getClientRects: rects,
    isConnected: opts.mounted !== false,
    parentElement: opts.parent ?? null,
  };
  styles.set(node, { visibility: "visible", opacity: "1", contain: "none", ...opts.style });
  return node as unknown as HTMLElement;
}

/** The Cinema player rectangle, with room beside it for social surfaces. */
const SLOT: Box = { left: 20, right: 900, top: 20, bottom: 500 };

let overlayNodes: HTMLElement[];
let seenSelectors: string[];

beforeEach(() => {
  overlayNodes = [];
  seenSelectors = [];
  vi.stubGlobal("getComputedStyle", (node: object) => styles.get(node) ?? {});
  vi.stubGlobal("document", {
    querySelectorAll: (selector: string) => {
      seenSelectors.push(selector);
      return WATCHED.every((part) => selector.includes(part)) ? overlayNodes : [];
    },
  });
  vi.stubGlobal(
    "DOMRect",
    class {
      left: number;
      top: number;
      width: number;
      height: number;
      right: number;
      bottom: number;
      constructor(x: number, y: number, width: number, height: number) {
        this.left = x;
        this.top = y;
        this.width = width;
        this.height = height;
        this.right = x + width;
        this.bottom = y + height;
      }
    },
  );
});

afterEach(() => {
  vi.unstubAllGlobals();
});

describe("player-obstruction guard", () => {
  it("watches every social surface", () => {
    unobscured(element(SLOT));
    expect(seenSelectors).toHaveLength(1);
    for (const part of WATCHED) expect(seenSelectors[0]).toContain(part);
  });

  it("pauses for the actual chat compose bar and nested roster controls", () => {
    const onPlayer = element({ left: 500, right: 950, top: 250, bottom: 340 });
    vi.stubGlobal("document", { querySelectorAll: (selector: string) =>
      selector.includes(".chat-compose-bar") ? [onPlayer] : [] });
    expect(unobscured(element(SLOT))).toBe(false);
    vi.stubGlobal("document", { querySelectorAll: (selector: string) =>
      selector.includes(".cinema-roster-popover") ? [onPlayer] : [] });
    expect(unobscured(element(SLOT))).toBe(false);
  });

  it("refuses a hidden slot and one clipped by a paint-contained parent", () => {
    expect(unobscured(element(SLOT, { style: { visibility: "hidden" } }))).toBe(false);
    const hidden = element({ left: 0, right: 1200, top: 0, bottom: 900 }, { style: { opacity: "0" } });
    expect(unobscured(element(SLOT, { parent: hidden }))).toBe(false);
    const clip = element({ left: 0, right: 500, top: 0, bottom: 900 }, { style: { contain: "paint" } });
    expect(unobscured(element(SLOT, { parent: clip }))).toBe(false);
  });

  it("ignores a transitively hidden overlay instead of pausing movie playback", () => {
    const hidden = element({ left: 0, right: 1200, top: 0, bottom: 900 }, { style: { opacity: "0" } });
    overlayNodes = [element({ left: 700, right: 1000, top: 100, bottom: 300 }, { parent: hidden })];
    expect(unobscured(element(SLOT))).toBe(true);
  });

  it("allows playback when social surfaces sit beside the player", () => {
    overlayNodes = [element({ left: 920, right: 1200, top: 20, bottom: 500 })];
    expect(unobscured(element(SLOT))).toBe(true);
  });

  it("pauses when a chat bubble stack overlaps the official player rectangle", () => {
    overlayNodes = [element({ left: 700, right: 1000, top: 100, bottom: 300 })];
    expect(unobscured(element(SLOT))).toBe(false);
  });

  it("pauses when the player is clipped by a scrolling ancestor", () => {
    const clip = element(
      { left: 0, right: 500, top: 0, bottom: 900 },
      { style: { overflowY: "auto" } },
    );
    expect(unobscured(element(SLOT, { parent: clip }))).toBe(false);
  });

  it("ignores overlays that are hidden or transparent", () => {
    overlayNodes = [
      element(
        { left: 100, right: 400, top: 100, bottom: 400 },
        { style: { visibility: "hidden" } },
      ),
      element({ left: 100, right: 400, top: 100, bottom: 400 }, { style: { opacity: "0" } }),
    ];
    expect(unobscured(element(SLOT))).toBe(true);
  });

  it("ignores an unmounted overlay that reports no client rects", () => {
    overlayNodes = [element({ left: 100, right: 400, top: 100, bottom: 400 }, { mounted: false })];
    expect(unobscured(element(SLOT))).toBe(true);
  });

  it("respects a paint-contained ancestor clipping the overlay off the player", () => {
    const dockClip = element(
      { left: 900, right: 1400, top: 0, bottom: 900 },
      { style: { contain: "paint" } },
    );
    overlayNodes = [
      element({ left: 100, right: 1400, top: 100, bottom: 400 }, { parent: dockClip }),
    ];
    expect(unobscured(element(SLOT))).toBe(true);
  });
});

describe("exact current player slot", () => {
  it("refuses transitional duplicate and absent slots, never selecting the first", () => {
    const one = element(SLOT), two = element(SLOT);
    expect(singlePlayerSlot([])).toBeNull();
    expect(singlePlayerSlot([one, two])).toBeNull();
    expect(singlePlayerSlot([one])).toBe(one);
    expect(singlePlayerSlot([element(SLOT, { mounted: false })])).toBeNull();
  });
  it("hides a document or handoff immediately and rejects invalid geometry", () => {
    const one = element(SLOT);
    expect(playerSlotBox(one, 1280, 900, true)?.visible).toBe(true);
    expect(playerSlotBox(one, 1280, 900, false)?.visible).toBe(false);
    expect(playerSlotBox(one, 800, 900, true)?.visible).toBe(false);
    expect(playerSlotBox(one, NaN, 900, true)).toBeNull();
    expect(playerSlotBox(element({ ...SLOT, left: NaN }), 1280, 900, true)).toBeNull();
  });
});

describe("player slot message gating", () => {
  const box = { left: 0, top: 0, width: 800, height: 450, visible: true };

  it("treats an equal slot as unchanged, including the null-ish first tick", () => {
    expect(sameSlotBox(undefined, null)).toBe(true);
    expect(sameSlotBox(null, null)).toBe(true);
    expect(sameSlotBox(box, { ...box })).toBe(true);
    expect(sameSlotBox(box, { ...box, visible: false })).toBe(false);
    expect(sameSlotBox(box, null)).toBe(false);
    expect(sameSlotBox(null, box)).toBe(false);
  });

  it("re-sends an unchanged message only on the heartbeat", () => {
    expect(messageDue(false, 0, 999)).toBe(false);
    expect(messageDue(false, 0, 1000)).toBe(true);
    expect(messageDue(true, 0, 1)).toBe(true);
  });

  it("collapses a 10 s idle playback to 10 messages instead of 100", () => {
    // The pre-fix tick sent `visible` and the same command on every 100 ms
    // tick; a settled, visible player now converges on the 1 s heartbeat.
    let gated = 0;
    let ungated = 0;
    let lastSent = Number.NEGATIVE_INFINITY;
    for (let tick = 0; tick < 100; tick += 1) {
      const now = tick * 100;
      ungated += 2; // visible + command, every tick, before the fix
      if (messageDue(false, lastSent, now)) {
        gated += 2; // visible + command, on change or heartbeat
        lastSent = now;
      }
    }
    expect(ungated).toBe(200);
    expect(gated).toBe(20);
  });
});

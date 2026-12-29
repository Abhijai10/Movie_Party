/** A clipped or obscured official player must pause instead of running behind UI. */
export function intersects(
  a: Pick<DOMRect, "left" | "right" | "top" | "bottom">,
  b: Pick<DOMRect, "left" | "right" | "top" | "bottom">,
): boolean {
  return a.left < b.right && a.right > b.left && a.top < b.bottom && a.bottom > b.top;
}
// Trusted shell surfaces must never be covered by the positioned official
// iframe. Keep the legacy selectors as well as the actual rendered classes.
const OBSTRUCTIONS = [
  ".camera-card", ".group-call-strip", ".chat-compose", ".chat-compose-bar",
  ".chat-history-panel", ".chat-bubble-stack", ".reaction-float-layer",
  ".ready-cinema-transition", ".lobby-social-dock", ".cinema-topbar",
  ".cinema-roster-popover", ".youtube-controls", ".room-mode-notice",
  ".youtube-runtime-error", '[role="dialog"]',
].join(",");

function visiblePath(node: HTMLElement): boolean {
  if (!node.isConnected || !node.getClientRects().length) return false;
  for (let el: HTMLElement | null = node; el; el = el.parentElement) {
    const style = getComputedStyle(el);
    if (style.display === "none" || style.visibility === "hidden" ||
        style.visibility === "collapse" || style.contentVisibility === "hidden" ||
        Number(style.opacity) === 0) return false;
  }
  return true;
}

function clips(style: CSSStyleDeclaration): boolean {
  return /hidden|auto|scroll|clip/.test(`${style.overflowX} ${style.overflowY}`) ||
    /paint|strict|content/.test(style.contain);
}

export function unobscured(slot: HTMLElement): boolean {
  if (!visiblePath(slot)) return false;
  const rect = slot.getBoundingClientRect();
  for (let parent = slot.parentElement; parent; parent = parent.parentElement) {
    if (clips(getComputedStyle(parent))) {
      const clip = parent.getBoundingClientRect();
      if (rect.left < clip.left || rect.right > clip.right ||
          rect.top < clip.top || rect.bottom > clip.bottom) return false;
    }
  }
  for (const overlay of document.querySelectorAll<HTMLElement>(OBSTRUCTIONS)) {
    if (!visiblePath(overlay)) continue;
    let clipped = overlay.getBoundingClientRect();
    for (let parent = overlay.parentElement; parent; parent = parent.parentElement) {
      if (clips(getComputedStyle(parent))) {
        const clip = parent.getBoundingClientRect();
        clipped = new DOMRect(
          Math.max(clipped.left, clip.left),
          Math.max(clipped.top, clip.top),
          Math.max(0, Math.min(clipped.right, clip.right) - Math.max(clipped.left, clip.left)),
          Math.max(0, Math.min(clipped.bottom, clip.bottom) - Math.max(clipped.top, clip.top)),
        );
      }
    }
    if (clipped.width > 0 && clipped.height > 0 && intersects(rect, clipped)) return false;
  }
  return true;
}

/** During animated route changes no stale or arbitrary first slot wins. */
export function singlePlayerSlot(nodes: ArrayLike<HTMLElement>): HTMLElement | null {
  const node = nodes.length === 1 ? nodes[0] : undefined;
  return node?.isConnected ? node : null;
}

/** Rectangle authority: one current player, finite bounds, full visibility and
 * no overlapping trusted UI. Hidden document and handoff suppress commands. */
export function playerSlotBox(
  slot: HTMLElement | null, viewportWidth: number, viewportHeight: number, allowed: boolean,
): SlotBox | null {
  if (!slot) return null;
  const rect = slot.getBoundingClientRect();
  if (![rect.left, rect.top, rect.width, rect.height, rect.right, rect.bottom,
        viewportWidth, viewportHeight].every(Number.isFinite)) return null;
  const parent = slot.parentElement?.getBoundingClientRect();
  const visible = allowed && rect.width >= 200 && rect.height >= 200 &&
    rect.left >= 0 && rect.top >= 0 && rect.right <= viewportWidth && rect.bottom <= viewportHeight &&
    (!parent || (rect.top >= parent.top && rect.bottom <= parent.bottom)) && unobscured(slot);
  return { left: rect.left, top: rect.top, width: rect.width, height: rect.height, visible };
}

/** Where the player slot sits, and whether it is allowed to play. */
export type SlotBox = {
  left: number;
  top: number;
  width: number;
  height: number;
  visible: boolean;
};

/** How often an unchanged `visible` / command is re-asserted, so a reloaded
 * frame still converges after a dropped message. */
export const PLAYER_MESSAGE_HEARTBEAT_MS = 1000;

/** True when both boxes describe the same slot; a new object with equal
 * numbers must not re-render the runtime. */
export function sameSlotBox(
  a: SlotBox | null | undefined,
  b: SlotBox | null | undefined,
): boolean {
  if (a == null || b == null) return (a ?? null) === (b ?? null);
  return (
    a.left === b.left &&
    a.top === b.top &&
    a.width === b.width &&
    a.height === b.height &&
    a.visible === b.visible
  );
}

/** True when a message must be sent: it changed, or the heartbeat is due. */
export function messageDue(
  changed: boolean,
  lastSentAt: number,
  now: number,
  heartbeatMs = PLAYER_MESSAGE_HEARTBEAT_MS,
): boolean {
  return changed || now - lastSentAt >= heartbeatMs;
}

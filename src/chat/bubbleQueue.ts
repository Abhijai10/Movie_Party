/**
 * ADR-0003 / UI_UX_SPEC §35 — ephemeral chat bubble queue.
 *
 * Pure state model for lower-third chat message bubbles:
 * - default lifetime 5 s (CHAT_BUBBLE_LIFETIME_MS);
 * - messages queue;
 * - maximum simultaneously visible: 3 (CHAT_BUBBLE_MAX_VISIBLE);
 * - when the cap is exceeded, the OLDEST message fades sooner — its
 *   remaining lifetime is shortened so the cap is never visually
 *   exceeded (§35: "Older messages fade sooner if necessary");
 * - subtitle-zone avoidance: when subtitles are active the bubble stack
 *   is offset above the band libass draws into, which grows with the
 *   chosen subtitle size (§66);
 * - reduced motion: no float/translate — the model carries the flag so
 *   the view renders a plain fade.
 */

import { subtitleZoneFraction } from "../playback/personalization";

export const CHAT_BUBBLE_LIFETIME_MS = 5_000;
export const CHAT_BUBBLE_MAX_VISIBLE = 3;
/** Shortened lifetime for a bubble displaced by the cap (fades sooner). */
export const DISPLACED_BUBBLE_LIFETIME_MS = 1_800;

export type ChatBubble = {
  id: string;
  sender: string;
  body: string;
  /** Monotonic ms timestamp the bubble was enqueued at. */
  shownAtMs: number;
  /** Lifetime this bubble was granted (full or displaced-shortened). */
  lifetimeMs: number;
};

export type ChatBubbleQueue = {
  bubbles: ChatBubble[];
  /** Bumped whenever the queue changes so views can key animations. */
  version: number;
  /**
   * Bubbles retired by the cap on the most recent enqueue, with their
   * fade-sooner lifetimes. The view renders their exit animation once;
   * the visible `bubbles` set never exceeds the cap.
   */
  lastRetired?: ChatBubble[];
};

export function emptyBubbleQueue(): ChatBubbleQueue {
  return { bubbles: [], version: 0 };
}

/**
 * Enqueue an incoming message. The newest message always gets the full
 * lifetime. If the queue is at the cap, the OLDEST bubble's lifetime is
 * shortened to the displaced value so it fades sooner — never dropped
 * instantly (the content stays readable for a beat), never left past the
 * cap.
 */
export function enqueueChatBubble(
  queue: ChatBubbleQueue,
  message: { id: string; sender: string; body: string },
  nowMs: number,
): ChatBubbleQueue {
  if (
    queue.bubbles.some((bubble) => bubble.id === message.id) ||
    queue.lastRetired?.some((bubble) => bubble.id === message.id)
  ) return queue;
  const bubble: ChatBubble = {
    id: message.id,
    sender: message.sender,
    body: message.body,
    shownAtMs: nowMs,
    lifetimeMs: CHAT_BUBBLE_LIFETIME_MS,
  };
  const bubbles = [...queue.bubbles, bubble];
  // §35: "Maximum simultaneously visible: 3. Older messages fade sooner if
  // necessary." When the queue is at the cap, the OLDEST bubble is retired
  // from the visible set — but with a fade-sooner lifetime so it never
  // vanishes instantly (the displaced lifetime, measured from now).
  const overflow = bubbles.length - CHAT_BUBBLE_MAX_VISIBLE;
  const displaced = overflow > 0 ? bubbles.slice(0, overflow) : [];
  const kept = overflow > 0 ? bubbles.slice(overflow) : bubbles;
  const retired: ChatBubble[] = [];
  for (const old of displaced) {
    const remaining = old.shownAtMs + old.lifetimeMs - nowMs;
    retired.push(
      remaining <= DISPLACED_BUBBLE_LIFETIME_MS
        ? old
        : {
            ...old,
            lifetimeMs: nowMs - old.shownAtMs + DISPLACED_BUBBLE_LIFETIME_MS,
          },
    );
  }
  const finalBubbles = kept.filter(
    (candidate) => nowMs < candidate.shownAtMs + candidate.lifetimeMs,
  );
  // The retired bubbles are exposed for one render pass of fade-out via
  // `retiring` — the visible set itself is hard-capped.
  return {
    bubbles: finalBubbles,
    version: queue.version + 1,
    ...(retired.length > 0 ? { lastRetired: retired } : {}),
  };
}

/**
 * Drop bubbles whose lifetime has elapsed at `nowMs`.
 */
export function pruneChatBubbles(queue: ChatBubbleQueue, nowMs: number): ChatBubbleQueue {
  const bubbles = renderableChatBubbles(queue, nowMs);
  const lastRetired = queue.lastRetired?.filter(
    (bubble) => nowMs < bubble.shownAtMs + bubble.lifetimeMs,
  );
  if (bubbles.length === queue.bubbles.length && lastRetired?.length === queue.lastRetired?.length) {
    return queue;
  }
  return { bubbles, version: queue.version + 1, ...(lastRetired?.length ? { lastRetired } : {}) };
}

/** The UI never renders an expired message, even when a timer was delayed. */
export function renderableChatBubbles(queue: ChatBubbleQueue, nowMs: number): ChatBubble[] {
  return queue.bubbles.filter((bubble) => nowMs < bubble.shownAtMs + bubble.lifetimeMs);
}

/**
 * §35/§66: the vertical offset (px) for the bubble stack, given the movie
 * height, whether subtitles are active and the subtitle size on screen.
 * Without subtitles the stack sits in the lower third; with subtitles it
 * clears the band libass actually draws into, which grows with font scale.
 */
export function bubbleStackOffsetPx(
  movieHeightPx: number,
  subtitlesActive: boolean,
  fontScale = 1,
  positionPercent?: number,
): number {
  if (!Number.isFinite(movieHeightPx) || movieHeightPx <= 0) {
    return 0;
  }
  const scale = Number.isFinite(fontScale) ? fontScale : 1;
  return Math.round(
    movieHeightPx * subtitleZoneFraction(subtitlesActive, scale, positionPercent),
  );
}

/** §35 reduced-motion: plain fade, no float/translate. */
export function bubbleMotion(reducedMotion: boolean): "fade" | "float" {
  return reducedMotion ? "fade" : "float";
}

import { useEffect, useRef } from "react";
import {
  bubbleMotion,
  bubbleStackOffsetPx,
  renderableChatBubbles,
  type ChatBubbleQueue,
} from "../chat/bubbleQueue";
import { useReducedMotion } from "../hooks/useReducedMotion";

type ChatBubblesProps = {
  queue: ChatBubbleQueue;
  /** Movie height in px — drives the §66 subtitle-zone offset. */
  movieHeightPx: number;
  subtitlesActive: boolean;
  /** The chosen (or default) subtitle size, so the band matches libass. */
  subtitleFontScale?: number;
  /** The chosen `sub-pos`; a higher position lifts the reserved band. */
  subtitlePosition?: number;
  onPrune: () => void;
};

/**
 * UI_UX_SPEC §35 (via ADR-0003): incoming chat messages render as
 * lower-third ephemeral bubbles — never a permanent sidebar (§27).
 * The stack rises above the subtitle-sensitive bottom-15 % zone when
 * subtitles are active, and respects reduced motion with a plain fade.
 * CSS handles the fade only; removing the DOM element never waits for an
 * animation event. A displaced bubble leaves immediately to preserve the cap.
 */
export function ChatBubbles({
  queue,
  movieHeightPx,
  subtitlesActive,
  subtitleFontScale = 1,
  subtitlePosition,
  onPrune,
}: ChatBubblesProps) {
  const prefersReducedMotion = useReducedMotion();
  const motionMode = bubbleMotion(prefersReducedMotion);
  const nowMs = performance.now();
  const initialRenderMs = useRef(nowMs);
  const bubbles = renderableChatBubbles(queue, nowMs);
  const hasRetained = queue.bubbles.length > 0 || Boolean(queue.lastRetired?.length);
  // The room owner prunes the current queue, not a view's older snapshot.
  useEffect(() => {
    if (!hasRetained) return;
    onPrune();
    const timer = window.setInterval(onPrune, 400);
    return () => { window.clearInterval(timer); };
  }, [hasRetained, onPrune]);

  const offsetPx = bubbleStackOffsetPx(
    movieHeightPx,
    subtitlesActive,
    subtitleFontScale,
    subtitlePosition,
  );

  return (
    <div
      data-testid="chat-bubbles"
      className="chat-bubble-stack"
      style={{ bottom: `calc(18% + ${String(offsetPx)}px)` }}
      aria-live="polite"
      aria-label="Chat messages"
    >
      {bubbles.map((bubble) => (
        <div
          key={bubble.id}
          className={`chat-bubble-item chat-bubble-${motionMode}`}
          style={{
            animationDuration: `${String(bubble.lifetimeMs)}ms`,
            // When Lobby/Cinema remounts, continue the same lifetime instead
            // of replaying the entrance of an already visible message.
            animationDelay: `${String(-Math.max(0, initialRenderMs.current - bubble.shownAtMs))}ms`,
          }}
        >
          <span>{bubble.sender}</span>
          {bubble.body}
        </div>
      ))}
    </div>
  );
}

export default ChatBubbles;

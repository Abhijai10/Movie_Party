import { AnimatePresence, m } from "framer-motion";
import { useEffect } from "react";
import {
  bubbleMotion,
  bubbleStackOffsetPx,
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
 * The retiring bubbles (displaced by the max-3 cap) get one exit pass.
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
  // The room owner prunes the current queue, not a view's older snapshot.
  useEffect(() => {
    if (queue.bubbles.length === 0) return;
    onPrune();
    const timer = window.setInterval(onPrune, 400);
    return () => { window.clearInterval(timer); };
  }, [queue.bubbles.length, onPrune]);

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
      <AnimatePresence initial={false}>
        {queue.bubbles.map((bubble) => (
          <m.div
            key={bubble.id}
            initial={motionMode === "float" ? { opacity: 0, y: 12 } : { opacity: 0 }}
            animate={{ opacity: 1, y: 0 }}
            exit={{ opacity: 0 }}
            transition={{ duration: 0.25, ease: "easeOut" }}
            className="chat-bubble-item"
          >
            <span>{bubble.sender}</span>
            {bubble.body}
          </m.div>
        ))}
      </AnimatePresence>
    </div>
  );
}

export default ChatBubbles;

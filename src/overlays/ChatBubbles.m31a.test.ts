import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  emptyBubbleQueue,
  enqueueChatBubble,
  pruneChatBubbles,
  type ChatBubbleQueue,
} from "../chat/bubbleQueue";
import { ChatBubbles } from "./ChatBubbles";

afterEach(() => { vi.useRealTimers(); });

const render = (queue: ChatBubbleQueue) => renderToStaticMarkup(createElement(ChatBubbles, {
  queue,
  movieHeightPx: 0,
  subtitlesActive: false,
  onPrune: () => undefined,
}));

describe("M31A bubble deadline, independent of animation completion", () => {
  it("omits expired content from actual component markup before any prune or animation callback", () => {
    vi.useFakeTimers();
    const queue = enqueueChatBubble(emptyBubbleQueue(), { id: "one", sender: "Room guest", body: "Time boxed note" }, performance.now());
    vi.advanceTimersByTime(500);
    expect(render(queue)).toContain("Time boxed note");
    expect(render(queue)).toContain("animation-delay:-500ms");
    vi.setSystemTime(0); // Changing wall time must not extend a bubble.
    vi.advanceTimersByTime(4_500);
    expect(render(queue)).not.toContain("Time boxed note");
    expect(pruneChatBubbles(queue, performance.now()).bubbles).toEqual([]);
  });

  it("keeps the three-item display cap even without an exit-animation event", () => {
    vi.useFakeTimers();
    const started = performance.now();
    let queue = emptyBubbleQueue();
    for (let n = 1; n <= 4; n += 1) {
      queue = enqueueChatBubble(queue, { id: String(n), sender: "Guest", body: `Line-${String(n)}` }, started);
    }
    const rendered = render(queue);
    expect(rendered).not.toContain("Line-1");
    expect(rendered).toContain("Line-4");
    expect(queue.lastRetired?.map(({ id }) => id)).toEqual(["1"]);
    const pruned = pruneChatBubbles(queue, started + 1800);
    expect(pruned.lastRetired).toBeUndefined();
    expect(pruned.bubbles).toHaveLength(3);
  });
});

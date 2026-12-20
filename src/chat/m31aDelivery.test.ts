import { describe, expect, it } from "vitest";
import { emptyBubbleQueue, enqueueChatBubble } from "./bubbleQueue";

describe("M31A chat delivery", () => {
  it("does not display both the command result and the snapshot echo for the same ID", () => {
    const message = { id: "one-send", sender: "Host", body: "One message" };
    const commandResult = enqueueChatBubble(emptyBubbleQueue(), message, 100);
    const authoritativeEcho = enqueueChatBubble(commandResult, message, 105);

    expect(authoritativeEcho.bubbles.map((bubble) => bubble.id)).toEqual(["one-send"]);
  });
});

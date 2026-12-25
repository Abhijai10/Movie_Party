import { describe, expect, it } from "vitest";
import { BackendCommandError } from "../backend/appRuntime";
import { classifyChatFailure } from "./useRoomChat";
import { emptyBubbleQueue, enqueueChatBubble } from "./bubbleQueue";

describe("M31A chat delivery", () => {
  it("does not display both the command result and the snapshot echo for the same ID", () => {
    const message = { id: "one-send", sender: "Host", body: "One message" };
    const commandResult = enqueueChatBubble(emptyBubbleQueue(), message, 100);
    const authoritativeEcho = enqueueChatBubble(commandResult, message, 105);

    expect(authoritativeEcho.bubbles.map((bubble) => bubble.id)).toEqual(["one-send"]);
  });
});


describe("M41F truthful chat receipts", () => {
  it("distinguishes explicit host refusal from unconfirmed delivery", () => {
    for(const code of ["001","002","005","008","009","012"]){
      expect(classifyChatFailure(new BackendCommandError("send_chat_message","MP-CHAT-"+code+" owned synthetic refusal"))).toBe("refused");
    }
    for(const code of ["010","011"]){
      expect(classifyChatFailure(new BackendCommandError("send_chat_message","MP-CHAT-"+code+" synthetic uncertain transport"))).toBe("failed");
    }
    expect(classifyChatFailure(Error("no matching receipt"))).toBe("failed");
  });
});

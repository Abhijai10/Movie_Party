import { describe, expect, it } from "vitest";
import { emptyRoomChat, ingestRoomChat, newChatMessageId } from "./roomChat";

const entry = (id: string, body = "same words") => ({ id, body, sender: "Partner" });
describe("M31A authoritative room chat ingestion", () => {
  it("creates distinct transport IDs with an RFC UUIDv4 shape", () => {
    const id = newChatMessageId();
    expect(id).toMatch(/^[0-9a-f]{8}-[0-9a-f]{4}-4[0-9a-f]{3}-[89ab][0-9a-f]{3}-[0-9a-f]{12}$/);
    expect(newChatMessageId()).not.toBe(id);
  });


  it("handles history-cap replacements and multiple messages in order without replay", () => {
    const history = Array.from({ length: 200 }, (_, index) => entry(String(index)));
    const open = ingestRoomChat(emptyRoomChat, "lifecycle1:room", history, false, 0, undefined);
    expect(open.queue.bubbles).toEqual([]);
    const next = [...history.slice(2), entry("two-hundred"), entry("two-oh-one")];
    const after = ingestRoomChat(open, "lifecycle1:room", next, false, 20, undefined);
    expect(after.queue.bubbles.map(({ id }) => id)).toEqual(["two-hundred", "two-oh-one"]);
    expect(after.unread).toBe(true);
    expect(ingestRoomChat(after, "lifecycle1:room", next, false, 30, undefined)).toBe(after);
  });

  it("hides incoming content in either privacy mode while keeping unread state", () => {
    const joined = ingestRoomChat(emptyRoomChat, "1:room", [], false, 0, undefined);
    const visible = ingestRoomChat(joined, "1:room", [entry("visible")], false, 10, new Set(["visible"]));
    expect(visible.unread).toBe(false);
    const history = [entry("visible"), entry("suppressed")];
    const hidden = ingestRoomChat(visible, "1:room", history, true, 15, undefined);
    expect(hidden.queue.bubbles).toEqual([]);
    expect(hidden.unread).toBe(true);
    const restored = ingestRoomChat(hidden, "1:room", history, false, 20, undefined);
    expect(restored.queue.bubbles).toEqual([]);
    expect(restored.unread).toBe(true);
  });

  it("keeps multiple same-room own IDs from becoming unread when an older receipt arrives late",()=>{
    const joined=ingestRoomChat(emptyRoomChat,"room",[],false,0,undefined);
    const after=ingestRoomChat(joined,"room",[entry("older"),entry("newer")],false,20,new Set(["older","newer"]));
    expect(after.unread).toBe(false);
    expect(after.queue.bubbles.map(x=>x.id)).toEqual(["older","newer"]);
  });

  it("does not inherit old bubbles or unread state on rejoining the same room", () => {
    const open = ingestRoomChat(emptyRoomChat, "1:room", [], false, 0, undefined);
    const old = ingestRoomChat(open, "1:room", [entry("a")], false, 20, undefined);
    const reopened = ingestRoomChat(old, "2:room", [entry("a")], false, 30, undefined);
    expect(reopened.queue.bubbles).toEqual([]);
    expect(reopened.unread).toBe(false);
  });
});

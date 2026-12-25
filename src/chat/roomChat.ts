import {
  emptyBubbleQueue,
  enqueueChatBubble,
  type ChatBubbleQueue,
} from "./bubbleQueue";

export type ChatEntry = { id: string; sender: string; body: string };
export const CHAT_BODY_MAX_BYTES = 2_000;
export const RECENT_CHAT_IDS = 800;

/** getRandomValues also works in desktop webviews without a secure-context randomUUID. */
export function newChatMessageId(): string {
  const bytes = crypto.getRandomValues(new Uint8Array(16));
  bytes[6] = ((bytes[6] ?? 0) & 0x0f) | 0x40;
  bytes[8] = ((bytes[8] ?? 0) & 0x3f) | 0x80;
  const hex = Array.from(bytes, (byte) => byte.toString(16).padStart(2, "0")).join("");
  return [hex.slice(0, 8), hex.slice(8, 12), hex.slice(12, 16), hex.slice(16, 20), hex.slice(20)].join("-");
}

export type RoomChatHistory = {
  roomKey: string | null;
  hidden: boolean;
  seenIds: string[];
  queue: ChatBubbleQueue;
  unread: boolean;
};

export const emptyRoomChat: RoomChatHistory = {
  roomKey: null,
  hidden: false,
  seenIds: [],
  queue: emptyBubbleQueue(),
  unread: false,
};

/** Consume authoritative history once, including replacements at the cap. */
export function ingestRoomChat(
  previous: RoomChatHistory,
  roomKey: string | null,
  history: readonly ChatEntry[],
  hidden: boolean,
  nowMs: number,
  ownIds: ReadonlySet<string> | undefined,
): RoomChatHistory {
  if (roomKey === null) return emptyRoomChat;
  if (roomKey !== previous.roomKey) {
    // Existing history on entry is baseline, not a series of new arrivals.
    return { ...emptyRoomChat, roomKey, hidden,
      seenIds: [...new Set(history.map(({ id }) => id))].slice(-RECENT_CHAT_IDS) };
  }

  const known = new Set(previous.seenIds);
  let queue = hidden && !previous.hidden ? emptyBubbleQueue() : previous.queue;
  let changed = hidden !== previous.hidden;
  let unread = previous.unread;
  for (const message of history) {
    if (known.has(message.id)) continue;
    known.add(message.id);
    changed = true;
    if (!ownIds?.has(message.id)) unread = true;
    if (!hidden) queue = enqueueChatBubble(queue, message, nowMs);
  }

  return changed
    ? { roomKey, hidden, seenIds: [...known].slice(-RECENT_CHAT_IDS), queue, unread }
    : previous;
}

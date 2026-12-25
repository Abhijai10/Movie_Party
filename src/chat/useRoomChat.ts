import { useCallback, useEffect, useRef, useState } from "react";
import { BackendCommandError, sendChatMessage, type AppSnapshot } from "../backend/appRuntime";
import { emptyBubbleQueue, pruneChatBubbles } from "./bubbleQueue";
import { CHAT_BODY_MAX_BYTES, RECENT_CHAT_IDS, emptyRoomChat, ingestRoomChat, newChatMessageId } from "./roomChat";

export type ChatDelivery = "sending" | "sent" | "failed" | "refused";
export function classifyChatFailure(error:unknown):"failed"|"refused" {
  return error instanceof BackendCommandError && /^MP-CHAT-(001|002|005|008|009|012)$/.test(error.code) ? "refused" : "failed";
}
type Attempt = {
  key: string;
  roomId: string;
  generation: number;
  id: string;
  body: string;
  delivery: ChatDelivery;
  retried?:boolean;
};

const noBubbles = emptyBubbleQueue();
const noMessages: AppSnapshot["chat"] = [];

/** Owned by the shell so navigation never creates a second message consumer. */
export function useRoomChat(
  snapshot: AppSnapshot | null,
  applySnapshot: (next: AppSnapshot) => void,
) {
  const roomId = snapshot?.room.active ? snapshot.room.roomId : null;
  const generation = snapshot?.sessionGeneration ?? 0;
  const key = roomId === null ? null : `${String(generation)}:${roomId}`;
  const history = snapshot?.chat ?? noMessages;
  const hidden = Boolean(snapshot?.ghostMode || snapshot?.privacyMode);
  const [roomChat, setRoomChat] = useState(emptyRoomChat);
  const [deliveryAttempt, setDeliveryAttempt] = useState<Attempt | null>(null);
  const attemptRef = useRef<Attempt | null>(null);
  const keyRef = useRef(key);
  keyRef.current = key;
  const ownIds=useRef<{key:string|null;ids:Set<string>}>({key,ids:new Set()});
  if(ownIds.current.key!==key)ownIds.current={key,ids:new Set()};

  useEffect(() => {
    if (attemptRef.current?.key !== key) {
      attemptRef.current = null;
      setDeliveryAttempt(null);
    }
    const ownAttempt = attemptRef.current;
    const nowMs = performance.now();
    setRoomChat((current) => ingestRoomChat(current, key, history, hidden, nowMs, ownIds.current.ids));
    if (ownAttempt && ownAttempt.delivery !== "sent" &&
        history.some(({ id }) => id === ownAttempt.id)) {
      const confirmed: Attempt = { ...ownAttempt, delivery: "sent" };
      attemptRef.current = confirmed;
      setDeliveryAttempt(confirmed);
    }
  }, [key, history, hidden]);

  const dispatch = (attempt: Attempt) => {
    attemptRef.current = attempt; // synchronously consumes a double submit
    setDeliveryAttempt(attempt);
    const ids=ownIds.current.ids;ids.add(attempt.id);
    if(ids.size>RECENT_CHAT_IDS){const oldest=ids.values().next().value;if(oldest)ids.delete(oldest);}
    const finish = (delivery: ChatDelivery) => {
      if (keyRef.current !== attempt.key || attemptRef.current !== attempt) return;
      const next = { ...attempt, delivery };
      attemptRef.current = next;
      setDeliveryAttempt(next);
    };

    void sendChatMessage(attempt.body, attempt.id, attempt.roomId, attempt.generation).then(
      (next) => {
        if (keyRef.current !== attempt.key) return;
        // Only the acknowledged snapshot or the live host echo feeds history.
        applySnapshot(next);
        finish("sent");
      },
      (error:unknown) => { finish(attempt.retried?"failed":classifyChatFailure(error)); },
    );
  };

  const submit = (draft: string): boolean => {
    const active = attemptRef.current;
    const body = draft.trim();
    if (
      hidden || key === null || roomId === null || body.length === 0 ||
      new TextEncoder().encode(draft).length > CHAT_BODY_MAX_BYTES ||
      (active?.key === key && active.delivery === "sending")
    ) return false;

    dispatch({ key, roomId, generation, id: newChatMessageId(), body, delivery: "sending" });
    return true;
  };

  const retry = () => {
    const prior = attemptRef.current;
    if (!hidden && prior?.key === key && prior.delivery === "failed") {
      dispatch({ ...prior, delivery: "sending", retried:true });
    }
  };

  const markRead = useCallback(() => {
    setRoomChat((current) => current.unread ? { ...current, unread: false } : current);
  }, []);

  const prune = useCallback(() => {
    const nowMs = performance.now();
    setRoomChat((current) => {
      const queue = pruneChatBubbles(current.queue, nowMs);
      return queue === current.queue ? current : { ...current, queue };
    });
  }, []);

  return {
    queue: !hidden && roomChat.roomKey === key ? roomChat.queue : noBubbles,
    unread: roomChat.roomKey === key && roomChat.unread,
    delivery: deliveryAttempt?.key === key ? deliveryAttempt.delivery : null,
    submit,
    retry,
    prune,
    markRead,
  };
}
export type RoomChat = ReturnType<typeof useRoomChat>;

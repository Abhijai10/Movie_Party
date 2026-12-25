import { useCallback, useEffect, useState } from "react";
import {
  acknowledgePendingDeepLink,
  listPendingDeepLinks,
  listenToDeepLinks,
  type NativeInviteQueue,
} from "../backend/appRuntime";
import { createReconnectingFeed } from "../hooks/reconnectingFeed";

export function newestInviteQueue(
  current: NativeInviteQueue,
  candidate: NativeInviteQueue,
): NativeInviteQueue {
  return current.revision >= candidate.revision ? current : candidate;
}

const startInviteFeed = createReconnectingFeed<NativeInviteQueue>();
export function useNativeInvites() {
  const [queue, setQueue] = useState<NativeInviteQueue>({ revision: -1, links: [] });
  const apply = useCallback((next: NativeInviteQueue) => {
    setQueue((current) => newestInviteQueue(current, next));
  }, []);
  useEffect(() => startInviteFeed(listPendingDeepLinks, (_, refresh) => listenToDeepLinks(refresh), apply), [apply]);
  const acknowledge = useCallback(async (id: number) => {
    apply(await acknowledgePendingDeepLink(id));
  }, [apply]);

  return { next: queue.links[0], acknowledge };
}

import { useCallback, useEffect, useState } from "react";
import {
  acknowledgePendingDeepLink,
  listPendingDeepLinks,
  listenToDeepLinks,
  type NativeInviteQueue,
} from "../backend/appRuntime";

export function newestInviteQueue(
  current: NativeInviteQueue,
  candidate: NativeInviteQueue,
): NativeInviteQueue {
  return current.revision >= candidate.revision ? current : candidate;
}

export function useNativeInvites() {
  const [queue, setQueue] = useState<NativeInviteQueue>({ revision: -1, links: [] });
  const apply = useCallback((next: NativeInviteQueue) => {
    setQueue((current) => newestInviteQueue(current, next));
  }, []);

  useEffect(() => {
    const lifecycle = { disposed: false };
    const isDisposed = () => lifecycle.disposed;
    let stop: (() => void) | undefined;
    const refresh = async () => {
      try {
        const next = await listPendingDeepLinks();
        if (!isDisposed()) apply(next);
      } catch {
        // URL payloads are sensitive. This path never logs them or backend details.
        if (!isDisposed()) console.error("Movie Party could not read pending invitations.");
      }
    };
    void (async () => {
      try {
        const unlisten = await listenToDeepLinks(() => { void refresh(); });
        if (isDisposed()) {
          unlisten();
          return;
        }
        stop = unlisten;
      } catch {
        if (!isDisposed()) console.error("Movie Party could not subscribe to invitation updates.");
      }
      // Read after the event listener is live. A simultaneous event may cause
      // another read; native sequence numbers keep results in order.
      if (!isDisposed()) await refresh();
    })();

    return () => {
      lifecycle.disposed = true;
      stop?.();
    };
  }, [apply]);

  const acknowledge = useCallback(async (id: number) => {
    apply(await acknowledgePendingDeepLink(id));
  }, [apply]);

  return { next: queue.links[0], acknowledge };
}

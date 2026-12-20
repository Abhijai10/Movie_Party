import { getAppSnapshot, listenToSnapshots, type AppSnapshot } from "../backend/appRuntime";
import { type UnlistenFn } from "@tauri-apps/api/event";
import { useCallback, useEffect, useRef, useState } from "react";

/** Events and command results share one ingestion path. Arrival order is not authority. */
export function latestSnapshot(
  current: AppSnapshot | null,
  candidate: AppSnapshot,
): AppSnapshot {
  return current !== null && current.revision >= candidate.revision ? current : candidate;
}

export function useAppSnapshot() {
  const [snapshot, setLatest] = useState<AppSnapshot | null>(null);
  const latest = useRef<AppSnapshot | null>(null);
  // Update the ordering watermark synchronously: a command callback can
  // finish in the same React batch as a pushed event. Equal revision is a
  // confirmed command/event duplicate, not a stale continuation.
  const setSnapshot = useCallback((next: AppSnapshot): boolean => {
    const current = latest.current;
    if (current !== null && current.revision > next.revision) return false;
    const accepted = latestSnapshot(current, next);
    if (accepted !== current) {
      latest.current = accepted;
      setLatest(accepted);
    }
    return true;
  }, []);

  useEffect(() => {
    let isMounted = true;
    let unlisten: UnlistenFn | null = null;

    const initialize = async () => {
      try {
        const dispose = await listenToSnapshots((next) => {
          if (isMounted) setSnapshot(next);
        });
        if (!isMounted) {
          dispose();
          return;
        }
        unlisten = dispose;
      } catch {
        // A failed event subscription must not prevent the initial read.
        console.error("Movie Party could not subscribe to runtime updates.");
      }
      try {
        const next = await getAppSnapshot();
        if (isMounted) setSnapshot(next);
      } catch {
        // The existing boot-error screen remains an honest fallback.
        console.error("Movie Party could not read the initial runtime state.");
      }
    };
    void initialize();

    return () => {
      isMounted = false;
      unlisten?.();
    };
  }, [setSnapshot]);

  return { snapshot, setSnapshot };
}

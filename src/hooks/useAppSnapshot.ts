import { getAppSnapshot, listenToSnapshots, type AppSnapshot } from "../backend/appRuntime";
import { useCallback, useEffect, useRef, useState } from "react";
import { createReconnectingFeed } from "./reconnectingFeed";

/** Events and command results share one ingestion path. Arrival order is not authority. */
export function latestSnapshot(
  current: AppSnapshot | null,
  candidate: AppSnapshot,
): AppSnapshot {
  return current !== null && current.revision >= candidate.revision ? current : candidate;
}

const startSnapshotFeed = createReconnectingFeed<AppSnapshot>();

export function useAppSnapshot() {
  const [snapshot, setLatest] = useState<AppSnapshot | null>(null);
  const [degraded, setDegraded] = useState(true);
  const latest = useRef<AppSnapshot | null>(null);
  // Equal revision is a command/event duplicate, not a stale continuation.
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

  useEffect(() => startSnapshotFeed(getAppSnapshot, listenToSnapshots, setSnapshot, setDegraded), [setSnapshot]);
  return { snapshot, setSnapshot, degraded };
}

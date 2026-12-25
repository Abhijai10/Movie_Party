import { useEffect } from "react";
import { getAppSnapshot, type AppSnapshot } from "../backend/appRuntime";

/** Visibility and webview connectivity are hints to reconcile local authority,
 * never evidence of OS suspension or authenticated transport loss. The native
 * runtime owns those decisions using its own clocks and peer connections. */
export function watchPartyHints(
  roomId: string,
  generation: number,
  read: () => Promise<AppSnapshot>,
  apply: (next: AppSnapshot) => unknown,
  visibility: Document = document,
  connectivity: Window = window,
) {
  const lifecycle = { active: true };
  const active = () => lifecycle.active;
  let pending = false;
  const refresh = async () => {
    if (!active() || pending) return;
    pending = true;
    try {
      const next = await read();
      if (active() && next.sessionGeneration === generation && next.room.roomId === roomId) apply(next);
    } catch { /* The snapshot feed owns retry and degraded UI. */ }
    finally { pending = false; }
  };
  const visible = () => { if (visibility.visibilityState === "visible") void refresh(); };
  const network = () => { void refresh(); };
  visibility.addEventListener("visibilitychange", visible);
  connectivity.addEventListener("online", network);
  connectivity.addEventListener("offline", network);
  return () => {
    lifecycle.active = false;
    visibility.removeEventListener("visibilitychange", visible);
    connectivity.removeEventListener("online", network);
    connectivity.removeEventListener("offline", network);
  };
}

export function usePartyRevalidation(
  roomId: string | null, generation: number, apply: (next: AppSnapshot) => unknown,
) {
  useEffect(() => roomId === null ? undefined
    : watchPartyHints(roomId, generation, getAppSnapshot, apply), [roomId, generation, apply]);
}

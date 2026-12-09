import { useEffect, useRef } from "react";

/** The failure events the backend models as recovery plans (§14). */
export type PartyFailureEvent = "SLEEP_WAKE" | "NETWORK_CHANGE" | "WIFI_DISCONNECT";

const SLEEP_WAKE_MIN_GAP_MS = 5_000;

/**
 * Network-event handling for an active party, extracted from AppShell (M3C).
 *
 * - SLEEP_WAKE: the OS hid the window for a real gap (lid close, sleep) and
 *   it came back visible, so clocks/buffers/devices are revalidated.
 * - NETWORK_CHANGE / WIFI_DISCONNECT: browser online/offline transitions map
 *   to the backend's modeled plans (revalidate and rebuild buffers on
 *   recovery; pause both on loss).
 *
 * Behaviour matches the previous inline effects exactly; this hook only owns
 * the listeners, not the recovery plans themselves.
 */
export function usePartyRevalidation(
  inParty: boolean,
  revalidate: (event: PartyFailureEvent, message: string) => void,
) {
  const lastHiddenAtRef = useRef<number | null>(null);

  useEffect(() => {
    if (!inParty) return undefined;
    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        lastHiddenAtRef.current = Date.now();
        return;
      }
      const hiddenAt = lastHiddenAtRef.current;
      lastHiddenAtRef.current = null;
      // Only a real gap (≥ 5 s) is a sleep/wake — quick app switches are
      // not; firing SLEEP_WAKE for those would pointlessly pause both.
      if (hiddenAt != null && Date.now() - hiddenAt >= SLEEP_WAKE_MIN_GAP_MS) {
        revalidate("SLEEP_WAKE", "Movie Party could not re-check the party after waking.");
      }
    };
    document.addEventListener("visibilitychange", onVisibility);
    return () => {
      document.removeEventListener("visibilitychange", onVisibility);
    };
  }, [inParty, revalidate]);

  useEffect(() => {
    if (!inParty) return undefined;
    const onOnline = () => {
      revalidate(
        "NETWORK_CHANGE",
        "Movie Party could not re-check the party after the network changed.",
      );
    };
    const onOffline = () => {
      revalidate(
        "WIFI_DISCONNECT",
        "Movie Party could not re-check the party after losing the network.",
      );
    };
    window.addEventListener("online", onOnline);
    window.addEventListener("offline", onOffline);
    return () => {
      window.removeEventListener("online", onOnline);
      window.removeEventListener("offline", onOffline);
    };
  }, [inParty, revalidate]);
}

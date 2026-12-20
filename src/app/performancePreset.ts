import { useSyncExternalStore } from "react";

export type PerformancePreset = "balanced" | "cinematic" | "low";
const key = "movie-party.performance";
const subscribers = new Set<() => void>();

export function currentPerformancePreset(): PerformancePreset {
  const value = typeof document === "undefined" ? null : document.documentElement.dataset.performance;
  return value === "cinematic" || value === "low" ? value : "balanced";
}

export function setPerformancePreset(value: PerformancePreset) {
  if (typeof document === "undefined" || value === currentPerformancePreset()) return;
  document.documentElement.dataset.performance = value;
  try {
    window.localStorage.setItem(key, value);
  } catch {
    // Apply in the current window even if local preference storage is unavailable.
  }
  for (const notify of subscribers) notify();
}

function subscribe(listener: () => void) {
  subscribers.add(listener);
  return () => { subscribers.delete(listener); };
}

export function usePerformancePreset(): PerformancePreset {
  return useSyncExternalStore(subscribe, currentPerformancePreset, () => "balanced");
}

export function optionalCallStatsInterval(preset: PerformancePreset): number {
  return preset === "low" ? 8_000 : 4_000;
}

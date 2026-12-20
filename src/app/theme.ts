import { useSyncExternalStore } from "react";

export type AppTheme = "dark" | "light";
export const THEME_STORAGE_KEY = "movie-party.theme";
const listeners = new Set<() => void>();

export function currentTheme(): AppTheme {
  return typeof document !== "undefined" && document.documentElement.dataset.theme === "light"
    ? "light"
    : "dark";
}

export function setTheme(theme: AppTheme): void {
  if (typeof document === "undefined" || theme === currentTheme()) return;
  document.documentElement.dataset.theme = theme;
  try {
    window.localStorage.setItem(THEME_STORAGE_KEY, theme);
  } catch {
    // The current window still switches if persistence is unavailable.
  }
  for (const listener of listeners) listener();
}

function subscribe(listener: () => void): () => void {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

// Only the controls subscribe. AppShell, routes and the player never remount.
export function useAppTheme(): AppTheme {
  return useSyncExternalStore(subscribe, currentTheme, () => "dark");
}

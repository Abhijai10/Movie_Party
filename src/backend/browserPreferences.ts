import { invoke } from "@tauri-apps/api/core";

export type BrowserChoice = "managed" | "chrome" | "edge" | "safari";
export type BrowserPreferences = {
  preferred: BrowserChoice;
  allowOfficialWindow?: boolean;
  overrides: Record<string, BrowserChoice>;
  connectionLabels: Partial<Record<BrowserChoice, string>>;
  confirmedSetup: Record<string, BrowserChoice>;
};
export type BrowserAvailability = {
  choice: BrowserChoice;
  installed: boolean;
  needsContainingApp: boolean;
};
export const BROWSER_CHOICES: { value: BrowserChoice; label: string }[] = [
  { value: "managed", label: "Movie Party managed Chromium" },
  { value: "chrome", label: "Chrome (my profile)" },
  { value: "edge", label: "Edge (my profile)" },
  { value: "safari", label: "Safari (my profile)" },
];
export const DEFAULT_BROWSER: BrowserPreferences = {
  preferred: "managed", overrides: {}, connectionLabels: {}, confirmedSetup: {},
};

export function browserLabel(choice: BrowserChoice): string {
  return BROWSER_CHOICES.find((entry) => entry.value === choice)?.label ?? "Browser";
}

export function browserChoice(preferences: BrowserPreferences, provider: string): BrowserChoice {
  return provider === "youtube" ? "managed" : preferences.overrides[provider] ?? preferences.preferred;
}

export async function readBrowserPreferences(): Promise<BrowserPreferences> {
  return invoke("browser_preferences");
}
export async function saveBrowserPreferences(settings: BrowserPreferences): Promise<BrowserPreferences> {
  return invoke("save_browser_preferences", { settings });
}
export async function listBrowserAvailability(): Promise<BrowserAvailability[]> {
  return invoke("browser_availability");
}
export async function registerChosenCompanionHost(browser: "chrome" | "edge", extensionId: string): Promise<string> {
  return invoke("companion_install_chosen_host", { browser, extensionId });
}

import type { DevicePlaybackOptions } from "../backend/appRuntime";
/**
 * Playback personalisation for M15, as the panel stores it.
 *
 * The rules here mirror `src-tauri/src/playback/subtitles.rs` on purpose: the
 * same clamp ranges and the same zone maths, so what the slider shows is what
 * libmpv is told and what the chat stack avoids. A value stored by an older
 * build is clamped on load rather than trusted.
 *
 * Preferences are per device and survive a restart (localStorage), while the
 * consents that matter for privacy (sharing, transcoding) live in the Rust
 * session and never persist — see `src-tauri/src/media/sharing.rs`.
 */

export const PERSONALIZATION_STORAGE_KEY = "movie-party.playback-personalization.v1";

/** The base fraction of frame height the chat stack reserves for subtitles. */
export const BASE_SUBTITLE_ZONE = 0.15;

export type SubtitleStyle = {
  /** libmpv `sub-scale`: 0.6 (small) to 2.0 (large). */
  fontScale: number;
  /** libmpv `sub-pos`: 60 to 100, distance from the top of the frame. */
  positionPercent: number;
  /** Opacity of the backing box: 0 (none) to 0.9 (opaque). */
  backgroundOpacity: number;
  /** libmpv `sub-border-size`: 0 to 6 pixels. */
  outline: number;
  bold: boolean;
};

export type QualityPreference = "original" | "adaptive";

export type PlaybackPersonalization = {
  qualityMode: QualityPreference;
  subtitleStyle: SubtitleStyle;
  deviceOptions?: DevicePlaybackOptions;
};

export const DEFAULT_SUBTITLE_STYLE: SubtitleStyle = {
  fontScale: 1,
  positionPercent: 100,
  backgroundOpacity: 0.45,
  outline: 2.5,
  bold: false,
};

/** Original quality is the product default; adaptive is opt-in only. */
export const DEFAULT_DEVICE_OPTIONS: DevicePlaybackOptions = {volume:100, muted:false, subtitleDelayMs:0, aspect:"auto"};
export const DEFAULT_PERSONALIZATION: PlaybackPersonalization = {
  qualityMode: "original",
  subtitleStyle: DEFAULT_SUBTITLE_STYLE,
};

export function clamp(value: number, min: number, max: number): number {
  if (Number.isNaN(value)) return min;
  return Math.min(max, Math.max(min, value));
}

export function clampSubtitleStyle(style: SubtitleStyle): SubtitleStyle {
  return {
    fontScale: clamp(style.fontScale, 0.6, 2),
    positionPercent: clamp(style.positionPercent, 60, 100),
    backgroundOpacity: clamp(style.backgroundOpacity, 0, 0.9),
    outline: clamp(style.outline, 0, 6),
    bold: style.bold,
  };
}

/**
 * The fraction of the frame height a showing subtitle track covers at this
 * scale and vertical position. Zero when no track is showing, so the chat
 * stack uses the whole frame.
 *
 * `positionPercent` is libmpv `sub-pos` (100 = bottom). Moving subtitles up
 * moves the top of their band up with them, so the chat stack has to clear
 * the space they actually occupy, not a fixed strip at the bottom.
 */
export function subtitleZoneFraction(
  active: boolean,
  fontScale: number,
  positionPercent: number = DEFAULT_SUBTITLE_STYLE.positionPercent,
): number {
  if (!active) return 0;
  const height = clamp(BASE_SUBTITLE_ZONE * clamp(fontScale, 0.6, 2), 0.08, 0.3);
  const lifted = Math.max(0, 100 - clamp(positionPercent, 0, 100)) / 100;
  return clamp(height + lifted, 0.08, 0.75);
}

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null;
}

function readNumber(source: Record<string, unknown>, key: string, fallback: number): number {
  const value = source[key];
  return typeof value === "number" ? value : fallback;
}

/** Parse whatever is in storage into a valid personalisation, or the default. */
export function parsePersonalization(raw: string | null): PlaybackPersonalization {
  if (!raw) return DEFAULT_PERSONALIZATION;
  let parsed: unknown;
  try {
    parsed = JSON.parse(raw);
  } catch {
    return DEFAULT_PERSONALIZATION;
  }
  if (!isRecord(parsed)) return DEFAULT_PERSONALIZATION;

  const qualityMode: QualityPreference =
    parsed.qualityMode === "adaptive" ? "adaptive" : "original";
  const style = isRecord(parsed.subtitleStyle) ? parsed.subtitleStyle : {};
  const options = isRecord(parsed.deviceOptions) ? parsed.deviceOptions : {};
  return {
    qualityMode,
    deviceOptions: {
      volume: Math.round(clamp(readNumber(options,"volume",100),0,100)),
      muted: options.muted===true,
      subtitleDelayMs: Math.round(clamp(readNumber(options,"subtitleDelayMs",0),-10000,10000)),
      aspect: options.aspect==="wide" || options.aspect==="classic" ? options.aspect : "auto",
    },
    subtitleStyle: clampSubtitleStyle({
      fontScale: readNumber(style, "fontScale", DEFAULT_SUBTITLE_STYLE.fontScale),
      positionPercent: readNumber(style, "positionPercent", DEFAULT_SUBTITLE_STYLE.positionPercent),
      backgroundOpacity: readNumber(
        style,
        "backgroundOpacity",
        DEFAULT_SUBTITLE_STYLE.backgroundOpacity,
      ),
      outline: readNumber(style, "outline", DEFAULT_SUBTITLE_STYLE.outline),
      bold: style.bold === true,
    }),
  };
}

type StorageLike = {
  getItem(key: string): string | null;
  setItem(key: string, value: string): void;
};

export function loadPersonalization(storage: StorageLike | null = safeStorage()): PlaybackPersonalization {
  if (!storage) return DEFAULT_PERSONALIZATION;
  try {
    return parsePersonalization(storage.getItem(PERSONALIZATION_STORAGE_KEY));
  } catch {
    return DEFAULT_PERSONALIZATION;
  }
}

export function savePersonalization(
  personalization: PlaybackPersonalization,
  storage: StorageLike | null = safeStorage(),
): void {
  if (!storage) return;
  try {
    storage.setItem(
      PERSONALIZATION_STORAGE_KEY,
      JSON.stringify({
        qualityMode: personalization.qualityMode,
        subtitleStyle: clampSubtitleStyle(personalization.subtitleStyle),
        deviceOptions: personalization.deviceOptions ?? loadPersonalization(storage).deviceOptions,
      }),
    );
  } catch {
    // A full or blocked storage must never break playback settings.
  }
}

function safeStorage(): StorageLike | null {
  try {
    return typeof window !== "undefined" ? window.localStorage : null;
  } catch {
    return null;
  }
}

/** A mode the measurement gate has not opened cannot be chosen as a default. */
export function adaptiveAllowed(modes: Array<{ mode: string; enabledByDefault: boolean }>): boolean {
  return modes.some((entry) => entry.mode === "adaptiveQuality" && entry.enabledByDefault);
}

/** Human copy for a tier, used by the quality select. */
export function tierLabel(tier: string): string {
  return tier === "original" ? "Original quality" : tier;
}

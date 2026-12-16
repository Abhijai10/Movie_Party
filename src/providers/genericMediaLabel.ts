import type { GenericMediaCandidate, GenericWebsiteSupport } from "../backend/appRuntime";

/**
 * Mirrors `WebsiteSupport::limit` on the Rust side. Unsupported HLS on
 * Chromium is labeled as manual instead of being described as supported.
 */
export function websiteSupportLabel(
  website: GenericWebsiteSupport | null | undefined,
): string | null {
  switch (website) {
    case "directMedia":
      return "Direct media: play, pause and seeking use this browser's own player.";
    case "nativeHls":
      return "HLS through this browser's own player (native HLS).";
    case "hlsUnsupported":
      return "This browser cannot play HLS without a script library Movie Party does not bundle. Playback stays manual; a page that supplies its own player may still work.";
    case "playerUnsupported":
      return "This player is not an HTML media element Movie Party can inspect. Playback stays manual.";
    default:
      return null;
  }
}

/** Video area at or below this is too small to be the movie (mirrors the Rust adapter). */
const MIN_VIDEO_AREA = 16_384;
const LARGE_VIDEO_AREA = 1_000_000;

/**
 * Mirrors `MediaCandidate::label` on the Rust side: facts only, never page
 * strings, which could be crafted to look like app copy.
 */
export function genericCandidateLabel(candidate: GenericMediaCandidate): string {
  const kind = candidate.kind === "audio" ? "Audio track" : "Video";
  const size =
    candidate.kind === "audio"
      ? ""
      : candidate.area >= LARGE_VIDEO_AREA
        ? ", large"
        : candidate.area <= MIN_VIDEO_AREA
          ? ", small"
          : "";
  const state = candidate.playing
    ? ", playing"
    : candidate.ended
      ? ", finished"
      : candidate.paused
        ? ", paused"
        : "";
  const short = candidate.token.split(":").pop() || candidate.token;
  return `${kind} #${short}${size}${state}`;
}

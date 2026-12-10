import type { GenericMediaCandidate } from "../backend/appRuntime";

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

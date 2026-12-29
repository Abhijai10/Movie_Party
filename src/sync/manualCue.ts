/** A visual cue for the local external companion only, not the room clock.
 * Never use this for native playback, peer Ready or a player command. */
export const MANUAL_CUE_DURATION_MS = 3_000;
export const MANUAL_CUE_GO_MS = 1_500;
export type ManualCue = { kind: "countdown"; seconds: number } | { kind: "go" } | null;
export function manualCueAt(deadline: number | null, now: number): ManualCue {
  if (deadline === null || !Number.isFinite(deadline) || !Number.isFinite(now)) return null;
  const remaining = deadline - now;
  if (remaining > MANUAL_CUE_DURATION_MS) return null;
  if (remaining > 0) return { kind: "countdown", seconds: Math.ceil(remaining / 1000) };
  return remaining >= -MANUAL_CUE_GO_MS ? { kind: "go" } : null;
}

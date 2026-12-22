/** Read-only projection: the Rust coordinator alone accepts ballots and starts playback. */
export function hasCurrentQuorum(
  localVote: string | undefined,
  participants: ReadonlyArray<{ connected: boolean; mediaReady: boolean }>,
): boolean {
  if (localVote !== undefined && localVote !== "accepted") return false;
  const current = participants.filter((p) => p.connected);
  return current.length >= 2 && current.every((p) => p.mediaReady);
}

export type SelectionContext = {
  state_epoch: string;
  host_sequence: number;
  content_revision: number;
};
export type YoutubeCommand = {
  serial: number;
  command_id: string;
  context: SelectionContext;
  operation_id: string | null;
  action: "PLAY" | "PAUSE" | "SEEK";
  target_ms: number;
  generation: number;
  expires_at_ms: number;
};
export type YoutubeMetadata = { title: string; channel: string; thumbnail: string };
export type YoutubeSnapshot = {
  enabled: boolean;
  chosen: boolean;
  canOpenManagedFallback: boolean;
  canOpenOfficialWindow?: boolean; // Absent on older runtimes: fail closed.
  managedFallback: boolean;
  returningFromManaged?: boolean;
  lease: string | null;
  command: YoutubeCommand | null;
  metadata: YoutubeMetadata | null;
  previewVideoId?: string;
  error: number | null;
};
export type Attachment = { url: string; origin: string; lease: string };
export type PlayerEvent = {
  type: "movieparty-youtube";
  lease: string;
  seq: number;
  observedAtMs?: number;
  videoId: string | null;
  player: {
    position_ms: number;
    duration_ms: number;
    buffer_ms: number;
    ready_state: number;
    paused: boolean;
    ended: boolean;
    seeking: boolean;
  };
  playable: boolean;
  metadata: YoutubeMetadata | null;
  error?: number;
  result?: {
    serial: number;
    command_id: string;
    outcome: "APPLIED" | "REJECTED" | "GESTURE_REQUIRED" | "TIMED_OUT" | "CANCELLED";
  } | null;
};
export function contextKey(context: SelectionContext): string {
  return `${context.state_epoch}:${String(context.host_sequence)}:${String(context.content_revision)}`;
}
export function acceptsMessage(
  event: MessageEvent,
  frame: Window | null,
  origin: string,
  lease: string,
  lastSeq: number,
): event is MessageEvent<PlayerEvent> {
  const data: unknown = event.data;
  if (
    event.source !== frame ||
    event.origin !== origin ||
    typeof data !== "object" ||
    data === null
  )
    return false;
  const value = data as Partial<PlayerEvent>;
  return (
    value.type === "movieparty-youtube" &&
    value.lease === lease &&
    Number.isSafeInteger(value.seq) &&
    Number(value.seq) > lastSeq &&
    Boolean(value.player)
  );
}
export function youtubeError(code: number | null | undefined, canOpen = false): string | null {
  const next = canOpen ? " Open YouTube separately or choose another video." : " Choose another video.";
  switch (code) {
    case 101:
    case 150:
      return "The owner does not allow embedded playback." + next;
    case 153:
      return "YouTube could not identify this desktop player." + next;
    case 100:
      return "This video may be private, removed, age-restricted or unavailable in your region." + next;
    case 2:
      return "YouTube rejected this video ID. Choose a supported video URL.";
    case 5:
      return "The in-app player could not play this video." + next;
    case 1000:
      return "Click Play in YouTube, then pause and retry Ready.";
    case 1001:
      return "The player did not load. Check your connection and retry." + next;
    default:
      return code == null ? null : "YouTube reported an unrecognized playback error." + next;
  }
}

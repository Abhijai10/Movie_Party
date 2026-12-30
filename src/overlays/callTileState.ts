export type CallTilePosition = {
  x: number;
  y: number;
};

export type CallTileSessionState = {
  position: CallTilePosition;
  isMinimized: boolean;
  isHidden: boolean;
  /**
   * UI_UX_SPEC §28: card width in px — default 184, user-resizable within
   * the 120–360 clamp. The minimized circle (§29) ignores this value.
   */
  sizePx: number;
  /**
   * Card HEIGHT in px — the resize grip drags both axes; the video stage
   * keeps its aspect via object-fit so any height within the clamp stays
   * presentable. The minimized circle ignores this value.
   */
  heightPx: number;
};

/** §28: default card width. */
export const CAMERA_CARD_DEFAULT_PX = 184;
/** §28: resizable clamp. */
export const CAMERA_CARD_MIN_PX = 120;
export const CAMERA_CARD_MAX_PX = 360;
/** Default camera tile height; the controls overlay does not reserve a row. */
export const CAMERA_CARD_DEFAULT_HEIGHT_PX = 150;
/**
 * Voice-only calls have no stage to show. Keeping the 16:9 hole would hide a
 * film behind an empty rectangle, so the card collapses to a header-height
 * bar: name, mute state and controls, nothing else.
 */
export const VOICE_CARD_DEFAULT_HEIGHT_PX = 68;
/** Height clamp: the header row must stay visible and the card stays
 * meaningfully smaller than the movie surface. */
export const CAMERA_CARD_MIN_HEIGHT_PX = 150;
export const CAMERA_CARD_MAX_HEIGHT_PX = 480;
/** §28: "Persist location locally" — the localStorage key. */
const CAMERA_CARD_POSITION_KEY = "mp_camera_card_position";

export type RemoteCallPresentation = {
  showVideo: boolean;
  showMutedIndicator: boolean;
  statusLabel: string;
};

const tileMargin = 12;
const obstacleClearance = 6;

export function createCallTileSessionState(
  mode: "VIDEO_VOICE" | "VOICE_ONLY" | "OFF" = "VIDEO_VOICE",
): CallTileSessionState {
  const viewportWidth = typeof window === "undefined" ? 1280 : window.innerWidth;
  // §28: top-right 24px margin default; a persisted location wins.
  const fallback = { x: viewportWidth - CAMERA_CARD_DEFAULT_PX - 24, y: 24 };
  return {
    position: loadCallTilePosition(fallback),
    isMinimized: false,
    isHidden: false,
    sizePx: CAMERA_CARD_DEFAULT_PX,
    heightPx: defaultCallTileHeight(mode),
  };
}

/**
 * The default card height for a call mode.
 *
 * A voice-only call has no video stage, so reserving one would cover the film
 * for nothing. A video call gets the 16:9 stage.
 */
export function defaultCallTileHeight(mode: "VIDEO_VOICE" | "VOICE_ONLY" | "OFF"): number {
  return mode === "VOICE_ONLY" ? VOICE_CARD_DEFAULT_HEIGHT_PX : CAMERA_CARD_DEFAULT_HEIGHT_PX;
}

/**
 * Follow a call-mode change without discarding a size the user chose.
 *
 * Only a card still at the default height for the PREVIOUS mode is resized;
 * once someone drags the card to a height they like, switching voice → video
 * must not silently undo that choice.
 */
export function withModeDefaultHeight(
  session: CallTileSessionState,
  previousMode: "VIDEO_VOICE" | "VOICE_ONLY" | "OFF",
  nextMode: "VIDEO_VOICE" | "VOICE_ONLY" | "OFF",
): CallTileSessionState {
  if (session.heightPx !== defaultCallTileHeight(previousMode)) {
    return session;
  }
  const nextHeight = defaultCallTileHeight(nextMode);
  if (nextHeight === session.heightPx) {
    return session;
  }
  return { ...session, heightPx: nextHeight };
}

/**
 * §28 "Persist location locally": the card position survives reloads via
 * localStorage. Corrupt or out-of-bounds values are ignored (the clamp
 * still runs on every drag), so a stale entry can never strand the card
 * off-screen.
 */
export function loadCallTilePosition(
  fallback: CallTilePosition,
  storage: Pick<Storage, "getItem"> | null = typeof window === "undefined"
    ? null
    : window.localStorage,
): CallTilePosition {
  if (storage == null) {
    return fallback;
  }
  try {
    const raw = storage.getItem(CAMERA_CARD_POSITION_KEY);
    if (raw == null) {
      return fallback;
    }
    const parsed = JSON.parse(raw) as { x?: unknown; y?: unknown };
    if (
      typeof parsed.x === "number" &&
      Number.isFinite(parsed.x) &&
      typeof parsed.y === "number" &&
      Number.isFinite(parsed.y)
    ) {
      return { x: parsed.x, y: parsed.y };
    }
  } catch {
    // Corrupt storage is not a reason to fail; fall back to the default.
  }
  return fallback;
}

/**
 * §28: persist the card location. Called on drag end.
 */
export function saveCallTilePosition(
  position: CallTilePosition,
  storage: Pick<Storage, "setItem"> | null = typeof window === "undefined"
    ? null
    : window.localStorage,
): void {
  if (storage == null) {
    return;
  }
  try {
    storage.setItem(CAMERA_CARD_POSITION_KEY, JSON.stringify(position));
  } catch {
    // Private-mode storage failures are non-fatal; the position simply
    // does not persist.
  }
}

/** §28: clamp a user resize to the 120–360 spec range. */
export function clampCameraCardSize(sizePx: number): number {
  if (!Number.isFinite(sizePx)) {
    return CAMERA_CARD_DEFAULT_PX;
  }
  return Math.min(CAMERA_CARD_MAX_PX, Math.max(CAMERA_CARD_MIN_PX, Math.round(sizePx)));
}

/** Clamp a user height resize to the vertical spec range. */
export function clampCameraCardHeight(heightPx: number): number {
  if (!Number.isFinite(heightPx)) {
    return CAMERA_CARD_DEFAULT_HEIGHT_PX;
  }
  return Math.min(CAMERA_CARD_MAX_HEIGHT_PX, Math.max(CAMERA_CARD_MIN_HEIGHT_PX, Math.round(heightPx)));
}

/**
 * Clamp the tile into the viewport. `reservedBottomPx` keeps the tile out
 * of a bottom strip that belongs to fixed UI — the cinema control dock's
 * final action row — so the floating call/chat card can never be dropped
 * on top of the final action button. Views without a bottom dock pass 0.
 */
export function clampCallTilePosition(
  position: CallTilePosition,
  viewport: { width: number; height: number },
  tile: { width: number; height: number },
  reservedBottomPx = 0,
  reservedTopPx = 0,
): CallTilePosition {
  const free = Math.max(0, viewport.height - tile.height - tileMargin * 2);
  const reservedBottom = Math.max(0, Math.min(reservedBottomPx, free));
  const minY = tileMargin + Math.max(0, Math.min(reservedTopPx, free - reservedBottom));
  const maxY = viewport.height - tile.height - tileMargin - reservedBottom;
  return {
    x: Math.min(
      Math.max(tileMargin, position.x),
      Math.max(tileMargin, viewport.width - tile.width - tileMargin),
    ),
    y: Math.min(Math.max(minY, position.y), Math.max(minY, maxY)),
  };
}

/** Nearest usable parking spot in viewport coordinates. Protect only occupied
 * chrome, not the empty horizontal space between status and room actions. */
export type TileObstacle = { left: number; right: number; top: number; bottom: number };

/**
 * A full-width dock anchored at the bottom cannot be avoided horizontally.
 * Limit only the rendered height, using observed viewport-relative bounds
 * and the same clearance as parking. A narrow/floating dock can still be
 * avoided by ordinary parking; it must not unnecessarily resize the card.
 */
export function callTileDockHeightLimit(
  viewport: { width: number; height: number },
  dock: TileObstacle | null | undefined,
  reservedTopPx = 0,
  reservedBottomPx = 0,
): number | null {
  if (!dock || ![viewport.width, viewport.height, dock.left, dock.right, dock.top, dock.bottom,
    reservedTopPx, reservedBottomPx].every(Number.isFinite) ||
    viewport.width <= tileMargin * 2 || viewport.height <= 0 ||
    dock.right <= dock.left || dock.bottom <= dock.top ||
    dock.left > tileMargin || dock.right < viewport.width - tileMargin ||
    dock.bottom < viewport.height - tileMargin || dock.top >= viewport.height) {
    return null;
  }
  const top = tileMargin + Math.max(0, reservedTopPx);
  const bottom = Math.min(dock.top - obstacleClearance,
    viewport.height - tileMargin - Math.max(0, reservedBottomPx));
  return Math.max(0, Math.floor(bottom - top));
}

/**
 * Keep the user's requested height distinct from the temporary rendered
 * limit. If a viewport cannot even fit the minimum, keep its controls
 * usable and let ordinary parking choose the closest reachable position.
 * Voice bars already shorter than the video minimum stay at their height.
 */
export function renderedCallTileHeight(requested: number, limit: number | null): number {
  const minimum = Math.min(requested, CAMERA_CARD_MIN_HEIGHT_PX);
  return limit === null ? requested : Math.min(requested, Math.max(minimum, limit));
}
export function parkCallTile(
  desired: CallTilePosition,
  viewport: { width: number; height: number },
  tile: { width: number; height: number },
  obstacles: readonly TileObstacle[],
  reservedBottom = 0,
  reservedTop = 0,
): CallTilePosition {
  const clamp = (p: CallTilePosition) => clampCallTilePosition(p, viewport, tile, reservedBottom, reservedTop);
  const point = clamp(desired);
  const boxes = obstacles.filter(b => b.right > b.left && b.bottom > b.top)
    .map(b => ({ left: b.left - obstacleClearance, right: b.right + obstacleClearance, top: b.top - obstacleClearance, bottom: b.bottom + obstacleClearance }));
  function overlap({ x, y }: CallTilePosition) {
    return boxes.reduce((sum, b) => sum +
      Math.max(0, Math.min(x + tile.width, b.right) - Math.max(x, b.left)) *
      Math.max(0, Math.min(y + tile.height, b.bottom) - Math.max(y, b.top)), 0);
  }
  if (!overlap(point)) return point;
  let best = point, cost = Infinity, distance = Infinity;
  // Touching any left/right/top/bottom boundary can be the nearest legal
  // solution; include intersections for adjoining or wrapped control groups.
  const xs = [point.x, tileMargin, viewport.width - tile.width - tileMargin, ...boxes.flatMap(b => [b.left - tile.width, b.right])];
  const ys = [point.y, tileMargin, viewport.height - tile.height - tileMargin, ...boxes.flatMap(b => [b.top - tile.height, b.bottom])];
  for (const x of xs) for (const y of ys) {
    const p = clamp({ x, y }), area = overlap(p);
    const d = (p.x - point.x) ** 2 + (p.y - point.y) ** 2;
    if (area < cost || (area === cost && d < distance)) {
      best = p; cost = area; distance = d;
    }
  }
  return best;
}

export function receivesLiveTrack(stream: MediaStream | null, kind: "audio" | "video"): boolean {
  const tracks = kind === "video" ? stream?.getVideoTracks() : stream?.getAudioTracks();
  return tracks?.some((track) => track.readyState === "live" && !track.muted) ?? false;
}

export function deriveRemoteCallPresentation(
  remoteCameraEnabled: boolean,
  remoteMicrophoneEnabled: boolean,
  remoteConnected: boolean,
): RemoteCallPresentation {
  return {
    showVideo: remoteCameraEnabled && remoteConnected,
    showMutedIndicator: !remoteMicrophoneEnabled,
    statusLabel: remoteConnected ? "Present" : "Away",
  };
}

/**
 * Close the call tile locally. Hiding is a purely local presentation
 * choice — the call itself (tracks, session, peer connection) is never
 * torn down by this action. Hanging up is a separate, explicit action.
 */
export function closeCallTileLocally(current: CallTileSessionState): CallTileSessionState {
  return { ...current, isHidden: true };
}

/**
 * Restore a locally-hidden tile. Position and minimized state are the
 * user's own prior choices and come back unchanged.
 */
export function showCallTile(current: CallTileSessionState): CallTileSessionState {
  return { ...current, isHidden: false };
}

/**
 * Minimize keeps the video/avatar stage visible and draggable while the
 * header, labels, and controls are compacted away; restoring returns the
 * full tile.
 */
export function minimizeCallTile(current: CallTileSessionState): CallTileSessionState {
  return { ...current, isMinimized: true };
}

export function restoreCallTile(current: CallTileSessionState): CallTileSessionState {
  return { ...current, isMinimized: false };
}

/**
 * Whether the drag surface may start a drag. Interactive controls inside
 * the tile (buttons, inputs) must never initiate dragging.
 */
export function canInitiateDragFrom(target: Element | null): boolean {
  if (target == null) {
    return false;
  }
  const nonDraggable = "button, input, textarea, select, a, [data-call-tile-control]";
  return !(target instanceof Element && target.closest(nonDraggable) != null);
}

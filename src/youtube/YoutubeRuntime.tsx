import { observationPump } from "./observationPump";
import { messageDue, sameSlotBox, singlePlayerSlot, playerSlotBox, type SlotBox } from "./visibility";
import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AppSnapshot } from "../backend/appRuntime";
import { acceptsMessage, contextKey, type Attachment, type PlayerEvent, type SelectionContext } from "./types";

export type YoutubeScope = { roomId: string; generation: number; videoId: string;
  selection: SelectionContext | null; expectedLease: string | null };
export function youtubeScope(snapshot: AppSnapshot | null): YoutubeScope | null {
  const roomId = snapshot?.room.roomId;
  if (!snapshot || !roomId || !snapshot.youtube) return null;
  const selected = snapshot.providerContent?.selection;
  const preview = snapshot.youtube.previewVideoId;
  if (!preview && selected?.provider !== "youtube") return null;
  const selection = !preview && selected ? { state_epoch: selected.state_epoch,
    host_sequence: selected.host_sequence, content_revision: selected.content_revision } : null;
  const videoId = preview ?? selected?.content_id;
  if (!videoId) return null;
  return { roomId, generation: snapshot.sessionGeneration, videoId,
    selection, expectedLease: snapshot.youtube.lease };
}
let disposeCurrent: { key: string; logical: () => string | null; pause: () => void; restore: () => void; dispose: () => void } | null = null;
/** Removing the owned iframe stops its media before the chosen browser opens. */
export function stopYoutubeFrame() {
  disposeCurrent?.dispose();
  disposeCurrent = null;
}
let handoff: { key: string; promise: Promise<AppSnapshot> } | null = null;
function handoffYoutube(key: string, run: () => Promise<AppSnapshot>): Promise<AppSnapshot> {
  if (handoff?.key === key) return handoff.promise;
  if (handoff) return Promise.reject(new Error("Wait for the current player handoff to finish."));
  const promise = run();
  handoff = { key, promise };
  void promise
    .finally(() => {
      if (handoff?.promise === promise) handoff = null;
    })
    .catch(() => undefined);
  return promise;
}
export function openRoomOfficial(scope: YoutubeScope): Promise<void> {
  return invoke("open_room_official", { scope });
}
export function setYoutubeDriver(scope: YoutubeScope): Promise<AppSnapshot> {
  return handoffYoutube("embed:" + JSON.stringify(scope), () => invoke<AppSnapshot>("youtube_driver", { scope }));
}
/** Only the user's explicit control can request this handoff. Keep the current lease on rejection. */
export function openManagedYoutubeFallback(scope: YoutubeScope): Promise<AppSnapshot> {
  const logical = scope.selection && `${scope.roomId}:${String(scope.generation)}:${contextKey(scope.selection)}`;
  return handoffYoutube("managed:" + JSON.stringify(scope), async () => {
    const old = disposeCurrent;
    if (!logical || (old && old.logical() !== logical)) throw new Error("The selected video changed. Choose playback again.");
    old?.pause();
    const after = await invoke<AppSnapshot>("open_managed_youtube_fallback", { scope }).catch((error: unknown) => {
      if (old && disposeCurrent === old && old.logical() === logical) old.restore();
      throw error;
    });
    if (old && disposeCurrent === old) { old.dispose(); disposeCurrent = null; }
    return after;
  });
}

// React StrictMode may acquire, release and reacquire before the original IPC
// completes. Share the pending request for this exact scope; stale scopes
// never acquire or detach the next route's lease.
type FrameRequest = { users: number; promise: Promise<Attachment>; scopeKey: string };
const acquiring = new Map<string, FrameRequest>();
function acquireFrame(scope: YoutubeScope): FrameRequest {
  const scopeKey = JSON.stringify(scope);
  const old = acquiring.get(scopeKey);
  if (old) { old.users++; return old; }
  const request = { users: 1, scopeKey, promise: invoke<Attachment>("youtube_attach", { scope }) };
  acquiring.set(scopeKey, request);
  return request;
}
function releaseFrame(request: FrameRequest) {
  request.users--;
  queueMicrotask(() => {
    if (request.users !== 0 || acquiring.get(request.scopeKey) !== request) return;
    acquiring.delete(request.scopeKey);
    void request.promise.then((v) => invoke("youtube_detach", { lease: v.lease })).catch(() => undefined);
  });
}

export function shouldAutoStart(
  hasSelection: boolean,
  chosen: boolean | undefined,
  allowAutomatic: boolean,
): boolean {
  return hasSelection && chosen === false && allowAutomatic;
}

function playerKey(snapshot: AppSnapshot | null): string | null {
  const selected = snapshot?.providerContent?.selection;
  const preview = snapshot?.youtube?.previewVideoId;
  if (!snapshot?.room.roomId || snapshot.room.active === false) return null;
  const owner = snapshot.room.roomId+":"+String(snapshot.sessionGeneration);
  return preview ? owner+":preview:"+preview
    : selected?.provider === "youtube" ? owner+":"+contextKey(selected) : null;
}

type ActiveRoute = { logical: string; binding: string; preview?: string; room: string; generation:number };
export function activePlayerRoute(snapshot: AppSnapshot | null, previous: ActiveRoute | null, ownedLease: string | null): ActiveRoute | null {
  const logical = playerKey(snapshot);
  const room = snapshot?.room.roomId;
  if (!logical || !room) return null;
  if (logical === previous?.logical) return previous;
  const selection = snapshot.providerContent?.selection;
  const promoted = previous?.room === room && previous.generation===snapshot.sessionGeneration && !!previous.preview &&
    selection?.provider === "youtube" && selection.content_id === previous.preview &&
    ownedLease !== null && snapshot.youtube?.lease === ownedLease;
  return { logical, binding: promoted ? previous.binding : logical, preview: snapshot.youtube?.previewVideoId, room, generation:snapshot.sessionGeneration };
}

export function YoutubeRuntime({
  snapshot,
  onSnapshot,
  allowAutomatic = true,
}: {
  snapshot: AppSnapshot | null;
  onSnapshot: (snapshot: AppSnapshot) => void;
  allowAutomatic?: boolean;
}) {
  const frame = useRef<HTMLIFrameElement>(null),
    current = useRef(snapshot),
    output = useRef(onSnapshot),
    route = useRef<ActiveRoute | null>(null),
    ownedLease = useRef<string | null>(null);
  current.current = snapshot;
  output.current = onSnapshot;
  const [attachment, setAttachment] = useState<(Attachment & { binding: string }) | null>(null),
    [error, setError] = useState<string | null>(null);
  const [box, setBox] = useState<{
    left: number;
    top: number;
    width: number;
    height: number;
    visible: boolean;
  } | null>(null);
  // Preflight promotes the same live video and lease into a room selection.
  // Keep that one owned player; any different content/context still detaches.
  route.current = activePlayerRoute(snapshot, route.current, ownedLease.current);
  const key = route.current?.binding;
  const enabled = Boolean(key && snapshot?.youtube?.enabled);
  const auto = shouldAutoStart(Boolean(key), snapshot?.youtube?.chosen, allowAutomatic);
  useEffect(() => {
    if (!auto) return;
    let disposed = false;
    const scope = youtubeScope(current.current);
    if (!scope) return;
    void setYoutubeDriver(scope)
      .then((next) => {
        if (!disposed) output.current(next);
      })
      .catch(() => {
        if (!disposed)
          setError(
            "Could not hand playback to the in-app player. Retry from the YouTube controls.",
          );
      });
    return () => {
      disposed = true;
    };
  }, [auto, key]);
  useEffect(() => {
    if (!enabled || !key) return;
    let disposed = false,
      lease: Attachment | null = null,
      lastSeq = 0,
      pausedForHandoff=false,
      visible = false;
    const isDisposed = () => disposed;
    const scope = youtubeScope(current.current);
    if (!scope) return;
    setError(null);
    setAttachment(null);
    setBox(null);
    stopYoutubeFrame();
    const send = (data: object) => {
      if (!lease || !frame.current?.contentWindow) return false;
      frame.current.contentWindow.postMessage({ ...data, lease: lease.lease }, lease.origin);
      return true;
    };
    const request = acquireFrame(scope);
    const shutdown = () => {
      if (disposed) return;
      disposed = true;
      send({ type: "dispose" });
      frame.current?.removeAttribute("src");
      setAttachment(null);
      if (lease) {
        if (ownedLease.current === lease.lease) ownedLease.current = null;
      }
      releaseFrame(request);
    };
    disposeCurrent = { key, logical: () => route.current?.logical ?? null,
      pause: () => {pausedForHandoff=true;send({ type: "visible", visible: false });}, restore: () => {pausedForHandoff=false;send({type:"visible",visible});}, dispose: shutdown };
    void request.promise
      .then((value) => {
        if (disposed) return;
        lease = value;
        ownedLease.current = lease.lease;
        const url = new URL(value.url);
        const hash = new URLSearchParams(url.hash.slice(1));
        hash.set("parent", location.origin);
        url.hash = hash.toString();
        setAttachment({ ...value, url: url.href, binding: key });
      })
      .catch(() => {
        if (!disposed) setError("Could not load the in-app player. Retry or open YouTube separately.");
      });
    const pump = observationPump(async (data: PlayerEvent) => {
      if (disposed || route.current?.binding !== key) return;
      const now = current.current;
      const selection = now?.providerContent?.selection;
      const pending = now?.youtube?.previewVideoId;
      const payload: Record<string, unknown> = { ...data }; delete payload.type;
      const next = pending
        ? await invoke<AppSnapshot>("youtube_preflight_event", { event: payload })
        : selection && await invoke<AppSnapshot>("youtube_event", {
          context: { state_epoch: selection.state_epoch, host_sequence: selection.host_sequence,
            content_revision: selection.content_revision }, event: payload });
      if (next && !isDisposed()) output.current(next);
    }, () => current.current?.youtube?.command?.serial ?? null);
    const receive = (event: MessageEvent) => {
      if (
        disposed ||
        !lease ||
        !acceptsMessage(
          event,
          frame.current?.contentWindow ?? null,
          lease.origin,
          lease.lease,
          lastSeq,
        )
      )
        return;
      lastSeq = event.data.seq;
      pump.add(event.data);
    };
    window.addEventListener("message", receive);
    // Sample the slot at 10 Hz so hiding the player still pauses it promptly,
    // but only send or re-render when something changed: the previous tick
    // re-sent `visible` and the same command, and allocated a new box object,
    // ten times a second for the whole film.
    let lastBox: SlotBox | null | undefined;
    let lastVisible = false;
    let lastVisibleAt = Number.NEGATIVE_INFINITY;
    let lastCommandKey: string | null = null;
    let lastCommandAt = Number.NEGATIVE_INFINITY;
    const sample = () => {
      if (disposed) return;
      const node = singlePlayerSlot(document.querySelectorAll<HTMLElement>("[data-youtube-slot]"));
      const nextBox = playerSlotBox(node, innerWidth, innerHeight,
        !pausedForHandoff && document.visibilityState === "visible");
      visible = nextBox?.visible ?? false;
      if (!sameSlotBox(lastBox, nextBox)) {
        lastBox = nextBox;
        setBox(nextBox);
      }
      const now = performance.now();
      // A pre-attachment tick is not a sent heartbeat. Retry as soon as an
      // actual frame exists, then continue normal bounded reassertion.
      if (messageDue(visible !== lastVisible, lastVisibleAt, now) && send({ type: "visible", visible })) {
        lastVisible = visible;
        lastVisibleAt = now;
      }
      const command = current.current?.youtube?.command;
      if (!command) return;
      const commandKey = [command.serial, command.action, command.target_ms].join(":");
      const sendable = visible || command.action === "PAUSE";
      if (sendable && messageDue(commandKey !== lastCommandKey, lastCommandAt, now) &&
          send({ type: "command", ...command })) {
        lastCommandKey = commandKey;
        lastCommandAt = now;
      }
    };
    const timer = window.setInterval(sample, 100);
    // Background timers can be throttled. A visibility change is an immediate
    // local pause/hide input, not a reason to wait for the next interval.
    document.addEventListener("visibilitychange", sample);
    sample();
    return () => {
      pump.clear();
      clearInterval(timer);
      document.removeEventListener("visibilitychange", sample);
      window.removeEventListener("message", receive);
      shutdown();
      if (disposeCurrent?.dispose === shutdown) disposeCurrent = null;
    };
  }, [enabled, key]);
  return (
    <>
      {enabled && attachment && attachment.binding === key && (
        <iframe
          ref={frame}
          src={attachment.url}
          title="YouTube video player"
          className="youtube-owned-frame"
          allow="autoplay; encrypted-media; camera 'none'; microphone 'none'; fullscreen 'none'; picture-in-picture 'none'"
          referrerPolicy="strict-origin-when-cross-origin"
          sandbox="allow-scripts allow-same-origin allow-presentation allow-popups allow-popups-to-escape-sandbox"
          style={{
            left: box?.left ?? 0,
            top: box?.top ?? 0,
            width: box?.width ?? 200,
            height: box?.height ?? 200,
            visibility: box?.visible ? "visible" : "hidden",
          }}
        />
      )}
      {error && (
        <p className="youtube-runtime-error" role="alert">
          {error}
        </p>
      )}
    </>
  );
}

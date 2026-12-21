import { messageDue, sameSlotBox, unobscured, type SlotBox } from "./visibility";
import { useEffect, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { AppSnapshot } from "../backend/appRuntime";
import { acceptsMessage, contextKey, type Attachment, type PlayerEvent, type SelectionContext } from "./types";

let disposeCurrent: { key: string; dispose: () => void } | null = null;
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
export function setYoutubeDriver(): Promise<AppSnapshot> {
  return handoffYoutube("embed", () => {
    stopYoutubeFrame();
    return invoke<AppSnapshot>("youtube_driver");
  });
}
/** No effect/view transition calls this action; the specific user control does. */
export function openManagedYoutubeFallback(room: string, context: SelectionContext): Promise<AppSnapshot> {
  const { state_epoch, host_sequence, content_revision } = context;
  const selected = { state_epoch, host_sequence, content_revision };
  const key = `${room}:${contextKey(selected)}`;
  return handoffYoutube(key, () => {
    if (disposeCurrent && disposeCurrent.key !== key) {
      return Promise.reject(new Error("The selected video changed. Choose playback again."));
    }
    stopYoutubeFrame();
    return invoke<AppSnapshot>("open_managed_youtube_fallback", { context: selected });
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
  if (!snapshot?.room.roomId) return null;
  return preview ? `${snapshot.room.roomId}:preview:${preview}`
    : selected?.provider === "youtube" ? `${snapshot.room.roomId}:${contextKey(selected)}` : null;
}

type ActiveRoute = { logical: string; binding: string; preview?: string; room: string };
export function activePlayerRoute(snapshot: AppSnapshot | null, previous: ActiveRoute | null, ownedLease: string | null): ActiveRoute | null {
  const logical = playerKey(snapshot);
  const room = snapshot?.room.roomId;
  if (!logical || !room) return null;
  if (logical === previous?.logical) return previous;
  const selection = snapshot.providerContent?.selection;
  const promoted = previous?.room === room && !!previous.preview &&
    selection?.provider === "youtube" && selection.content_id === previous.preview &&
    ownedLease !== null && snapshot.youtube?.lease === ownedLease;
  return { logical, binding: promoted ? previous.binding : logical, preview: snapshot.youtube?.previewVideoId, room };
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
  const [attachment, setAttachment] = useState<Attachment | null>(null),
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
    void setYoutubeDriver()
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
      visible = false;
    const isDisposed = () => disposed;
    let tail: Promise<unknown> = Promise.resolve();
    setError(null);
    setAttachment(null);
    stopYoutubeFrame();
    const send = (data: object) => {
      if (lease && frame.current?.contentWindow)
        frame.current.contentWindow.postMessage({ ...data, lease: lease.lease }, lease.origin);
    };
    const shutdown = () => {
      if (disposed) return;
      disposed = true;
      send({ type: "dispose" });
      frame.current?.removeAttribute("src");
      setAttachment(null);
      if (lease) {
        if (ownedLease.current === lease.lease) ownedLease.current = null;
        void invoke("youtube_detach", { lease: lease.lease }).catch(() => undefined);
      }
    };
    disposeCurrent = { key, dispose: shutdown };
    void invoke<Attachment>("youtube_attach")
      .then((value) => {
        if (disposed) {
          void invoke("youtube_detach", { lease: value.lease }).catch(() => undefined);
          return;
        }
        lease = value;
        ownedLease.current = lease.lease;
        const url = new URL(value.url);
        const hash = new URLSearchParams(url.hash.slice(1));
        hash.set("parent", location.origin);
        url.hash = hash.toString();
        setAttachment({ ...value, url: url.href });
      })
      .catch(() => {
        if (!disposed) setError("Could not load the in-app player. Retry or open YouTube separately.");
      });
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
      const data: PlayerEvent = event.data;
      const payload: Record<string, unknown> = { ...data };
      delete payload.type;
      tail = tail.catch(() => undefined).then(async () => {
          if (disposed) return;
          const now = current.current;
          const selection = now?.providerContent?.selection;
          const pending = now?.youtube?.previewVideoId;
          if (route.current?.binding !== key) return;
          try {
            const next = pending
              ? await invoke<AppSnapshot>("youtube_preflight_event", { event: payload })
              : selection && await invoke<AppSnapshot>("youtube_event", {
                context: {
                  state_epoch: selection.state_epoch,
                  host_sequence: selection.host_sequence,
                  content_revision: selection.content_revision,
                },
                event: payload,
              });
            if (next && !isDisposed()) output.current(next);
          } catch {
            /* Unconfirmed metadata and superseded frames cannot advance readiness. */
          }
        });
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
    const timer = window.setInterval(() => {
      const node = document.querySelector<HTMLElement>("[data-youtube-slot]");
      const rect = node?.getBoundingClientRect();
      visible = Boolean(
        rect &&
        rect.width >= 200 &&
        rect.height >= 200 &&
        rect.top >= 0 &&
        rect.left >= 0 &&
        rect.bottom <= innerHeight &&
        rect.right <= innerWidth &&
        document.visibilityState === "visible" &&
        node &&
        unobscured(node),
      );
      let nextBox: SlotBox | null = null;
      if (rect) {
        const parent = node?.parentElement?.getBoundingClientRect();
        if (parent && (rect.top < parent.top || rect.bottom > parent.bottom)) visible = false;
        nextBox = {
          left: rect.left,
          top: rect.top,
          width: rect.width,
          height: rect.height,
          visible,
        };
      } else {
        visible = false;
      }
      if (!sameSlotBox(lastBox, nextBox)) {
        lastBox = nextBox;
        setBox(nextBox);
      }
      const now = Date.now();
      if (messageDue(visible !== lastVisible, lastVisibleAt, now)) {
        lastVisible = visible;
        lastVisibleAt = now;
        send({ type: "visible", visible });
      }
      const command = current.current?.youtube?.command;
      if (!command) return;
      const commandKey = [command.serial, command.action, command.target_ms].join(":");
      const sendable = visible || command.action === "PAUSE";
      if (sendable && messageDue(commandKey !== lastCommandKey, lastCommandAt, now)) {
        lastCommandKey = commandKey;
        lastCommandAt = now;
        send({ type: "command", ...command });
      }
    }, 100);
    return () => {
      clearInterval(timer);
      window.removeEventListener("message", receive);
      shutdown();
      if (disposeCurrent?.dispose === shutdown) disposeCurrent = null;
    };
  }, [enabled, key]);
  return (
    <>
      {attachment && (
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

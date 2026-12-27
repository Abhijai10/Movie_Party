// The Create screen is hosted by the primary "main" webview only. Use the
// published Tauri event API scoped to that webview; do not subscribe globally.
import { listen, TauriEvent, type EventCallback, type UnlistenFn } from "@tauri-apps/api/event";
export type ListenOptions = NonNullable<Parameters<typeof listen>[2]>;
type Subscribe = <T>(
  event: string,
  cb: EventCallback<T>,
  options: ListenOptions,
) => Promise<UnlistenFn>;
export async function onMainFileDrop(
  hover: (v: boolean) => void,
  drop: (paths: string[]) => void,
  subscribe: Subscribe = listen,
) {
  const options: ListenOptions = { target: { kind: "Webview", label: "main" } },
    undo: UnlistenFn[] = [];
  let active = true;
  const stop = () => {
    active = false;
    for (const f of undo.splice(0)) f();
  };
  try {
    for (const key of [
      TauriEvent.DRAG_ENTER,
      TauriEvent.DRAG_OVER,
      TauriEvent.DRAG_DROP,
      TauriEvent.DRAG_LEAVE,
    ]) {
      undo.push(
        await subscribe<{ paths?: string[] }>(
          key,
          (e) => {
            if (!active) return;
            hover(key === TauriEvent.DRAG_ENTER || key === TauriEvent.DRAG_OVER);
            if (key === TauriEvent.DRAG_DROP && Array.isArray(e.payload.paths))
              drop(e.payload.paths);
          },
          options,
        ),
      );
    }
  } catch (e) {
    stop();
    throw e;
  }
  return stop;
}

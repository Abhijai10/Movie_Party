import { describe, expect, it, vi } from "vitest";
import { TauriEvent, type EventCallback } from "@tauri-apps/api/event";
import { onMainFileDrop, type ListenOptions } from "./mainFileDrop";
describe("native file drops on the primary webview", () => {
  it("keeps enter/over/leave feedback; only a native drop supplies paths", async () => {
    const hs = new Map<string, (e: { payload: { paths?: string[] } }) => void>(),
      undo = vi.fn(),
      hover = vi.fn(),
      drop = vi.fn();
    const sub = <T>(event: string, cb: EventCallback<T>, options: ListenOptions) => {
      expect(options.target).toEqual({ kind: "Webview", label: "main" });
      hs.set(event, cb as (event: { payload: { paths?: string[] } }) => void);
      return Promise.resolve(undo);
    };
    const stop = await onMainFileDrop(hover, drop, sub);
    for (const key of [
      TauriEvent.DRAG_ENTER,
      TauriEvent.DRAG_OVER,
      TauriEvent.DRAG_LEAVE,
      TauriEvent.DRAG_DROP,
    ])
      hs.get(key)?.({ payload: { paths: ["/owned/movie.webm"] } });
    expect(hover.mock.calls).toEqual([[true], [true], [false], [false]]);
    expect(drop.mock.calls).toEqual([[["/owned/movie.webm"]]]);
    stop();
    stop();
    expect(undo).toHaveBeenCalledTimes(4);
    hs.get(TauriEvent.DRAG_DROP)?.({ payload: { paths: ["/owned/retired.webm"] } });
    expect(drop).toHaveBeenCalledTimes(1);
  });
  it("cleans up partial registrations if a later listen fails", async () => {
    let n = 0;
    const undo = vi.fn();
    await expect(
      onMainFileDrop(vi.fn(), vi.fn(), () => {
        if (++n === 3) return Promise.reject(new Error("fixture"));
        return Promise.resolve(undo);
      }),
    ).rejects.toThrow("fixture");
    expect(undo).toHaveBeenCalledTimes(2);
  });
});

import { expect, it, vi } from "vitest";
import type { AppSnapshot } from "../backend/appRuntime";
const ipc = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: ipc }));
import { openManagedYoutubeFallback, setYoutubeDriver, stopYoutubeFrame, shouldAutoStart } from "./YoutubeRuntime";
const selection = { state_epoch: "synthetic-selection", host_sequence: 3, content_revision: 1 };
it("serializes player handoff and coalesces StrictMode duplicate requests", async () => {
  let finish: ((value: AppSnapshot) => void) | undefined;
  ipc.mockReturnValueOnce(
    new Promise<AppSnapshot>((resolve) => {
      finish = resolve;
    }),
  );
  const first = setYoutubeDriver(),
    duplicate = setYoutubeDriver();
  expect(duplicate).toBe(first);
  expect(ipc).toHaveBeenCalledExactlyOnceWith("youtube_driver");
  await expect(openManagedYoutubeFallback("local-room", selection)).rejects.toThrow("handoff");
  const snapshot = { screen: "LOBBY" } as AppSnapshot;
  finish?.(snapshot);
  await expect(first).resolves.toBe(snapshot);
  ipc.mockResolvedValueOnce(snapshot);
  const renderedSelection = { ...selection, title: "Public fixture", canonical_url: "https://www.youtube.com/watch?v=abcdefghijk" };
  await openManagedYoutubeFallback("local-room", renderedSelection);
  expect(ipc).toHaveBeenLastCalledWith("open_managed_youtube_fallback", { context: selection });
  stopYoutubeFrame();
});

it("only requests the in-app player on first eligible render, never a browser", () => {
  expect(shouldAutoStart(true, false, false)).toBe(false);
  expect(shouldAutoStart(true, false, true)).toBe(true);
  expect(shouldAutoStart(true, true, true)).toBe(false);
  expect(shouldAutoStart(false, false, true)).toBe(false);
});

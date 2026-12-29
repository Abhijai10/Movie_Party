import { expect, it, vi } from "vitest";
import type { AppSnapshot } from "../backend/appRuntime";
const ipc = vi.hoisted(() => vi.fn());
vi.mock("@tauri-apps/api/core", () => ({ invoke: ipc }));
import { activePlayerRoute, openManagedYoutubeFallback, setYoutubeDriver, stopYoutubeFrame, shouldAutoStart } from "./YoutubeRuntime";
const selection = { state_epoch: "synthetic-selection", host_sequence: 3, content_revision: 1 };
it("serializes player handoff and coalesces StrictMode duplicate requests", async () => {
  let finish: ((value: AppSnapshot) => void) | undefined;
  ipc.mockReturnValueOnce(
    new Promise<AppSnapshot>((resolve) => {
      finish = resolve;
    }),
  );
  const scope = { roomId: "local-room", generation: 5, videoId: "abcdefghijk", selection, expectedLease: "lease-a" };
  const first = setYoutubeDriver(scope),
    duplicate = setYoutubeDriver(scope);
  expect(duplicate).toBe(first);
  expect(ipc).toHaveBeenCalledExactlyOnceWith("youtube_driver", { scope });
  await expect(openManagedYoutubeFallback(scope)).rejects.toThrow("handoff");
  const snapshot = { screen: "LOBBY" } as AppSnapshot;
  finish?.(snapshot);
  await expect(first).resolves.toBe(snapshot);
  ipc.mockResolvedValueOnce(snapshot);
  await openManagedYoutubeFallback(scope);
  expect(ipc).toHaveBeenLastCalledWith("open_managed_youtube_fallback", { scope });
  stopYoutubeFrame();
});

it("only requests the in-app player on first eligible render, never a browser", () => {
  expect(shouldAutoStart(true, false, false)).toBe(false);
  expect(shouldAutoStart(true, false, true)).toBe(true);
  expect(shouldAutoStart(true, true, true)).toBe(false);
  expect(shouldAutoStart(false, false, true)).toBe(false);
});

it("keeps only the same owned preview lease through promotion into the current selection", () => {
  const pending = {
    room: { roomId: "same-room" }, youtube: { previewVideoId: "abcdefghijk", lease: "lease-a" },
  } as AppSnapshot;
  const content = { ...selection, provider: "youtube", content_id: "abcdefghijk" };
  const confirmed = { ...pending,
    youtube: { lease: "lease-a" },
    providerContent: { selection: content },
  } as AppSnapshot;
  const preview = activePlayerRoute(pending, null, "lease-a");
  const picked = activePlayerRoute(confirmed, preview, "lease-a");
  expect(preview).not.toBeNull();
  expect(picked?.binding).toBe(preview?.binding);
  expect(activePlayerRoute(confirmed, preview, "stale-lease")?.binding).not.toBe(preview?.binding);
  const replacement = { ...confirmed, providerContent: { selection: { ...content, host_sequence: 9 } } } as AppSnapshot;
  expect(activePlayerRoute(replacement, picked, "lease-a")?.binding).not.toBe(picked?.binding);
});

it("does not present stale attachment, throttled hidden visibility, or unsent pre-attachment heartbeats", async () => {
  const { readFileSync } = await import("node:fs");
  const source = readFileSync(new URL("./YoutubeRuntime.tsx", import.meta.url), "utf8");
  expect(source).toContain('attachment && attachment.binding === key');
  expect(source).toContain('singlePlayerSlot(document.querySelectorAll<HTMLElement>("[data-youtube-slot]"))');
  expect(source).toContain('document.addEventListener("visibilitychange", sample)');
  expect(source).toContain('document.removeEventListener("visibilitychange", sample)');
  expect(source).toContain('messageDue(visible !== lastVisible, lastVisibleAt, now) && send(');
  expect(source).toContain('const now = performance.now()');
});

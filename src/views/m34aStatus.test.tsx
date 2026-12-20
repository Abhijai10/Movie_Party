import { renderToStaticMarkup } from "react-dom/server";
import { afterEach, describe, expect, it, vi } from "vitest";
import { BackendCommandError, listSchedules } from "../backend/appRuntime";
import { SearchStatus, runDiscoverSearch } from "./DiscoverView";
import { HomeView } from "./HomeView";
import { cinemaShortcut } from "./CinemaView";

const { invoke } = vi.hoisted(() => ({ invoke: vi.fn() }));
vi.mock("@tauri-apps/api/core", () => ({ invoke }));

afterEach(() => vi.resetAllMocks());
const noop = () => undefined;

describe("M34A negative results are not successful empty lists", () => {
  it("keeps a rejected Discover command distinct from loading and no matching rows", async () => {
    invoke.mockRejectedValueOnce("MP-STORE-001 unavailable");
    const failed = await runDiscoverSearch("sample title");
    let html = renderToStaticMarkup(<SearchStatus result={failed} retry={noop} />);
    expect(html).toContain('role="alert"');
    expect(html).toContain("Try again");
    expect(html).not.toContain("No matches");
    expect(renderToStaticMarkup(<SearchStatus result={{ kind: "loading" }} retry={noop} />)).toContain("Searching");

    invoke.mockResolvedValueOnce([]);
    const empty = await runDiscoverSearch("sample title");
    html = renderToStaticMarkup(<SearchStatus result={empty} retry={noop} />);
    expect(html).toContain("No matches");
    expect(html).not.toContain('role="alert"');
  });

  it("preserves a real upcoming-list error code and Home shows a recovery action", async () => {
    invoke.mockRejectedValueOnce("MP-STORE-001 unavailable");
    const rejected = listSchedules();
    await expect(rejected).rejects.toBeInstanceOf(BackendCommandError);
    await expect(rejected).rejects.toMatchObject({ command: "list_schedules", code: "MP-STORE-001" });

    const markup = renderToStaticMarkup(<HomeView
      onCreate={noop} onJoin={noop} upcoming={[]} upcomingState="error" preloadProgress={{}}
      mediaNameById={(id) => id} onOpenSettings={noop} onOpenSchedule={noop} onOpenFriends={noop}
      onOpenWatchlist={noop} onOpenDiscover={noop} scheduleNotice="Could not cancel that screening. Try again."
      onRefreshUpcoming={noop}
    />);
    expect(markup).toContain("Could not read upcoming parties");
    expect(markup).toContain("Could not cancel that screening");
    expect(markup).not.toContain("Ready to preload");
  });
});

describe("M34A documented Cinema shortcuts", () => {
  it("only offers the dock’s playback commands where authorized", () => {
    expect(cinemaShortcut(" ", true, false)).toBe("playback");
    expect(cinemaShortcut("ArrowLeft", true, false)).toBe("back");
    expect(cinemaShortcut("ArrowRight", false, true)).toBeNull();
  });

  it("never offers a mic, camera or chat shortcut while social controls are hidden", () => {
    for (const key of ["M", "V", "Enter", "C"]) expect(cinemaShortcut(key, true, false)).toBeNull();
    expect(cinemaShortcut("M", false, true)).toBe("mic");
    expect(cinemaShortcut("V", false, true)).toBe("camera");
  });
});

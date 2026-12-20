import { describe, expect, it, vi } from "vitest";
import { startPanelPoll } from "./panelPoll";
import { currentPerformancePreset, optionalCallStatsInterval, setPerformancePreset } from "../app/performancePreset";

const settle = async () => {
  for (let count = 0; count < 5; count++) await Promise.resolve();
};

describe("M34A bounded UI-only measurement reads", () => {
  it("gives the panel one poller, never overlaps an encode/read, and ignores late replies after closing", async () => {
    let tick: (() => void) | undefined;
    const clock = {
      setInterval: vi.fn((fn: TimerHandler) => { tick = fn as () => void; return 7; }),
      clearInterval: vi.fn(),
    };
    let resolve: (value: number) => void = () => undefined;
    const pending = new Promise<number>((accept) => { resolve = accept; });
    const read = vi.fn<() => Promise<number>>().mockReturnValueOnce(pending).mockRejectedValueOnce(Error()).mockReturnValueOnce(pending);
    const update = vi.fn();
    const failure = vi.fn();
    const stop = startPanelPoll(read, update, failure, clock);
    expect(clock.setInterval).toHaveBeenCalledExactlyOnceWith(expect.any(Function), 1_000);
    tick?.();
    tick?.();
    tick?.();
    expect(read).toHaveBeenCalledTimes(1);
    resolve(9);
    await settle();
    expect(update).toHaveBeenCalledExactlyOnceWith(9);
    tick?.();
    await settle();
    expect(failure).toHaveBeenCalledTimes(1);
    tick?.();
    stop();
    await settle();
    expect(update).toHaveBeenCalledTimes(1);
    expect(clock.clearInterval).toHaveBeenCalledExactlyOnceWith(7);
  });

  it("defaults to Balanced; Low samples optional stats half as often without writing a video-quality preference", () => {
    const document = { documentElement: { dataset: {} } };
    const setItem = vi.fn();
    vi.stubGlobal("document", document);
    vi.stubGlobal("window", { localStorage: { setItem } });
    try {
      expect(currentPerformancePreset()).toBe("balanced");
      setPerformancePreset("low");
      expect(currentPerformancePreset()).toBe("low");
      expect(setItem).toHaveBeenCalledExactlyOnceWith("movie-party.performance", "low");
      expect(optionalCallStatsInterval("low")).toBe(8_000);
      expect(optionalCallStatsInterval("balanced")).toBe(4_000);
      expect(optionalCallStatsInterval("cinematic")).toBe(4_000);
    } finally {
      vi.unstubAllGlobals();
    }
  });
});

import { describe, expect, it } from "vitest";
import { plannedPreloadWithIntent, preloadEarliestOnly } from "./ScheduleView";

describe("M41 schedule editing retains the saved preload intention", () => {
  const minute = 60_000;
  const start = Date.parse("2027-02-10T15:00:00Z");
  const prior = { scheduledStartUtcMs: start, plannedPreloadUtcMs: start - 90 * minute };
  it("keeps the exact earlier saved preload on an unchanged or movie-only edit", () => {
    expect(plannedPreloadWithIntent(start - 15 * minute, start, prior, null))
      .toBe(prior.plannedPreloadUtcMs);
  });
  it("retimes the retained lead relative to the newly selected start", () => {
    const edited = start + 30 * minute;
    expect(plannedPreloadWithIntent(edited - 15 * minute, edited, prior, null))
      .toBe(edited - 90 * minute);
  });
  it("takes a fresh earlier safe recommendation, never a later legacy one", () => {
    expect(plannedPreloadWithIntent(start - 120 * minute, start, prior, null))
      .toBe(start - 120 * minute);
    expect(plannedPreloadWithIntent(start - 15 * minute, start, {
      ...prior, plannedPreloadUtcMs: start - 5 * minute,
    }, null)).toBe(start - 15 * minute);
  });
  it("keeps a deliberate slider adjustment relative to current safe recommendation", () => {
    const recommended = start - 15 * minute;
    expect(plannedPreloadWithIntent(recommended, start, prior, 0)).toBe(recommended);
    expect(plannedPreloadWithIntent(recommended, start, prior, 30)).toBe(recommended - 30 * minute);
    expect(plannedPreloadWithIntent(recommended, start, prior, -10)).toBe(recommended);
  });
  it("preserves exact non-step saved lead and handles malformed prior lead safely", () => {
    const recommendation = start - 15 * minute;
    const exact = start - 37 * minute - 12_345;
    expect(plannedPreloadWithIntent(recommendation, start, {
      ...prior, plannedPreloadUtcMs: exact,
    }, null)).toBe(exact);
    expect(plannedPreloadWithIntent(recommendation, start, {
      ...prior, plannedPreloadUtcMs: start + minute,
    }, null)).toBe(recommendation);
    expect(plannedPreloadWithIntent(recommendation, start, {
      ...prior, plannedPreloadUtcMs: NaN,
    }, null)).toBe(recommendation);
  });
  it("retains create form safety-buffer semantics without a saved plan", () => {
    const recommendation = start - 15 * minute;
    expect(plannedPreloadWithIntent(recommendation, start, null, null)).toBe(recommendation);
    expect(plannedPreloadWithIntent(recommendation, start, null, 60))
      .toBe(preloadEarliestOnly(recommendation, 60));
  });
});

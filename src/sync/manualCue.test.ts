import { describe, expect, it } from "vitest";
import { manualCueAt } from "./manualCue";
describe("local-only external companion cue", () => {
  it("states the exact monotonic 3-second cue and never replays a late go cue", () => {
    expect(manualCueAt(4000,1000)).toEqual({kind:"countdown",seconds:3});
    expect(manualCueAt(4000,2000)).toEqual({kind:"countdown",seconds:2});
    expect(manualCueAt(4000,3999)).toEqual({kind:"countdown",seconds:1});
    expect(manualCueAt(4000,4000)).toEqual({kind:"go"});
    expect(manualCueAt(4000,5501)).toBeNull();
    expect(manualCueAt(null,4000)).toBeNull();
    expect(manualCueAt(4000,999)).toBeNull();
    expect(manualCueAt(Infinity,1000)).toBeNull();
  });
});

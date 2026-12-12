import { describe, expect, it } from "vitest";
import { CALL_AUDIO_BPS, callCapacityAdvice, callCapacityNote } from "./callCapacity";

const base = {
  perGuestBps: 1_500_000,
  cameraBps: 550_000,
  measured: true,
};

describe("M19C call capacity advice", () => {
  it("allows group video when the measured uplink has the headroom", () => {
    const advice = callCapacityAdvice({
      ...base,
      uplinkBps: 20_000_000,
      guestCount: 3,
    });
    expect(advice.support).toBe("VIDEO_VOICE");
    expect(advice.callUplinkBps).toBe(3 * (550_000 + CALL_AUDIO_BPS));
    expect(advice.headroomBps).toBe(20_000_000 - 3 * 1_500_000);
  });

  it("falls back to voice when video would not fit above the movie", () => {
    const advice = callCapacityAdvice({
      ...base,
      uplinkBps: 5_500_000,
      guestCount: 3,
    });
    expect(advice.support).toBe("VOICE_ONLY");
    expect(advice.reason).toContain("Video needs");
  });

  it("refuses the call when even voice would starve the movie", () => {
    const advice = callCapacityAdvice({
      ...base,
      uplinkBps: 4_000_000,
      guestCount: 3,
    });
    expect(advice.support).toBe("UNAVAILABLE");
    expect(advice.callUplinkBps).toBe(0);
  });

  it("starts on voice only while the uplink is unknown", () => {
    const advice = callCapacityAdvice({ ...base, uplinkBps: null, guestCount: 2 });
    expect(advice.support).toBe("VOICE_ONLY");
    expect(advice.reason).toContain("not known");
  });

  it("says when video rests on the conservative default", () => {
    const advice = callCapacityAdvice({
      ...base,
      uplinkBps: 8_000_000,
      guestCount: 1,
    });
    expect(callCapacityNote(advice, false)).toContain("not a measurement");
    expect(callCapacityNote(advice, true)).toBeNull();
  });

  it("has nothing to offer an empty party", () => {
    expect(callCapacityAdvice({ ...base, uplinkBps: 20_000_000, guestCount: 0 }).support).toBe(
      "UNAVAILABLE",
    );
  });
});

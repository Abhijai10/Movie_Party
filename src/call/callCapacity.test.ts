import { describe, expect, it } from "vitest";
import {
  CALL_AUDIO_BPS,
  callCapacityAdvice,
  callCapacityNote,
  partyCameraAllowed,
} from "./callCapacity";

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

/**
 * M19C follow-up: the camera gate as CinemaView derives it from one snapshot.
 *
 * These are synthetic snapshots — a roster, the room's capacity field (or its
 * absence) and the ladder's encoder target — so the decision is exercised
 * without a renderer, a backend or a device.
 */
type SyntheticCapacity = {
  uplinkBps: number;
  perGuestBps: number;
  measured: boolean;
  source: "measured" | "hostConfigured" | "conservativeDefault";
};

type SyntheticParticipant = { id: string; role: "HOST" | "GUEST"; connected: boolean };

type SyntheticSnapshot = {
  room: { partyCapacity: SyntheticCapacity | null };
  participants: SyntheticParticipant[];
  call: { camera: { targetBitrateBps: number } };
};

function snapshot(
  participantCount: number,
  partyCapacity: SyntheticCapacity | null,
  cameraBps = 550_000,
): SyntheticSnapshot {
  const participants: SyntheticParticipant[] = [{ id: "self", role: "HOST", connected: true }];
  for (let index = 1; index < participantCount; index += 1) {
    participants.push({ id: `guest-${String(index)}`, role: "GUEST", connected: true });
  }
  return { room: { partyCapacity }, participants, call: { camera: { targetBitrateBps: cameraBps } } };
}

function cameraGate(snap: SyntheticSnapshot, cameraRequested = true): boolean {
  const capacity = snap.room.partyCapacity;
  const advice = callCapacityAdvice({
    uplinkBps: capacity?.uplinkBps ?? null,
    perGuestBps: capacity?.perGuestBps ?? 1_500_000,
    cameraBps: snap.call.camera.targetBitrateBps,
    measured: capacity?.measured ?? false,
    guestCount: snap.participants.filter(
      (participant) => participant.role === "GUEST" && participant.connected,
    ).length,
  });
  return partyCameraAllowed({
    localCameraEnabled: cameraRequested,
    capacityKnown: capacity != null,
    advice,
  });
}

describe("M19C follow-up: no group camera before capacity says video fits", () => {
  it("keeps a three-person party's camera shut while capacity is unknown", () => {
    expect(cameraGate(snapshot(3, null))).toBe(false);
    expect(cameraGate(snapshot(4, null))).toBe(false);
  });

  it("still offers the camera in the two-person party V1 shipped", () => {
    expect(cameraGate(snapshot(2, null))).toBe(true);
    expect(cameraGate(snapshot(1, null))).toBe(true);
    // A locally muted camera stays shut whatever the capacity says.
    expect(cameraGate(snapshot(2, null), false)).toBe(false);
  });

  it("keeps the camera shut when the known capacity cannot carry video", () => {
    const starved: SyntheticCapacity = {
      uplinkBps: 3_200_000,
      perGuestBps: 1_500_000,
      measured: true,
      source: "measured",
    };
    // The movie reservation alone takes 3 Mbps of the 3.2 Mbps; voice still fits.
    expect(cameraGate(snapshot(3, starved))).toBe(false);
  });

  it("opens the camera as soon as capacity permits it, without a remount", () => {
    const roomy: SyntheticCapacity = {
      uplinkBps: 20_000_000,
      perGuestBps: 1_500_000,
      measured: true,
      source: "measured",
    };
    expect(cameraGate(snapshot(3, null))).toBe(false);
    expect(cameraGate(snapshot(3, roomy))).toBe(true);
  });

  it("keeps measured, configured and default capacity distinct, not unknown", () => {
    const configured: SyntheticCapacity = {
      uplinkBps: 8_000_000,
      perGuestBps: 1_500_000,
      measured: false,
      source: "hostConfigured",
    };
    const fallback: SyntheticCapacity = { ...configured, source: "conservativeDefault" };
    // A figure — even an assumed one — is a model to compute against.
    expect(cameraGate(snapshot(3, configured))).toBe(true);
    expect(cameraGate(snapshot(3, fallback))).toBe(true);
    // The same configured figure, too small for the movie plus two cameras.
    expect(cameraGate(snapshot(3, { ...configured, uplinkBps: 4_000_000 }))).toBe(false);
  });
});

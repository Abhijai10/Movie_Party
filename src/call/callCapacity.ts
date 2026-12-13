/**
 * M19C: what the measured party uplink can actually carry of a call.
 *
 * The call competes with the movie stream for the host's uplink. The star in
 * ADR-0008 means the host sends its camera to every guest and each guest sends
 * its camera and voice to the host; a guest's camera is not forwarded onward,
 * so the host's uplink is the only fan-out that grows with party size.
 *
 * Nothing here invents a throughput figure: the inputs are the snapshot's own
 * capacity (measured, host-configured or conservative default) and the encoder
 * target the backend's camera ladder is using.
 */

export type CallSupport = "VIDEO_VOICE" | "VOICE_ONLY" | "UNAVAILABLE";

export type CallCapacityAdvice = {
  support: CallSupport;
  /** Bits/s the call adds to the host's uplink, for the whole party. */
  callUplinkBps: number;
  headroomBps: number;
  /** The party size the advice was computed for. */
  guestCount: number;
  reason: string;
};

export const CALL_AUDIO_BPS = 48_000;

export type CallCapacityInput = {
  /** Host uplink in bits/s; `null` before a party exists. */
  uplinkBps: number | null;
  /** Movie bits/s reserved per guest by the existing capacity model. */
  perGuestBps: number;
  guestCount: number;
  /** The camera ladder's current encoder target. */
  cameraBps: number;
  /** True when the uplink figure was observed, not configured or defaulted. */
  measured: boolean;
};

export function callCapacityAdvice(input: CallCapacityInput): CallCapacityAdvice {
  const guests = Math.max(input.guestCount, 0);
  const uplink = input.uplinkBps ?? 0;
  const movieBps = input.perGuestBps * guests;
  const headroomBps = Math.max(uplink - movieBps, 0);
  const videoPerGuest = input.cameraBps + CALL_AUDIO_BPS;
  const audioPerGuest = CALL_AUDIO_BPS;

  if (guests === 0) {
    return {
      support: "UNAVAILABLE",
      callUplinkBps: 0,
      headroomBps,
      guestCount: guests,
      reason: "No one else is in the party yet.",
    };
  }
  if (uplink <= 0) {
    return {
      support: "VOICE_ONLY",
      callUplinkBps: 0,
      headroomBps,
      guestCount: guests,
      reason: "The host uplink is not known yet, so the call starts on voice only.",
    };
  }

  const videoCost = videoPerGuest * guests;
  if (headroomBps >= videoCost) {
    return {
      support: "VIDEO_VOICE",
      callUplinkBps: videoCost,
      headroomBps,
      guestCount: guests,
      reason: `${String(Math.round(videoCost / 1000))} kbps of call fits in ${String(
        Math.round(headroomBps / 1000),
      )} kbps of headroom above the movie.`,
    };
  }

  const voiceCost = audioPerGuest * guests;
  if (headroomBps >= voiceCost) {
    return {
      support: "VOICE_ONLY",
      callUplinkBps: voiceCost,
      headroomBps,
      guestCount: guests,
      reason: `Video needs ${String(Math.round(videoCost / 1000))} kbps but only ${String(
        Math.round(headroomBps / 1000),
      )} kbps is free above the movie.`,
    };
  }

  return {
    support: "UNAVAILABLE",
    callUplinkBps: 0,
    headroomBps,
    guestCount: guests,
    reason: `The movie alone uses the measured ${String(
      Math.round(uplink / 1000),
    )} kbps uplink; a call would starve it.`,
  };
}

/**
 * May this device's camera open?
 *
 * A party that carries a capacity model — measured, host-configured or the
 * conservative default — opens video only when that model says video fits
 * beside the movie. A snapshot with no capacity field at all predates M13: it
 * keeps the two-person call V1 verified, but absence of the field is not
 * evidence that a group's fan-out fits the host's uplink, so a group waits for
 * it and starts on voice. The microphone is never part of this decision.
 */
export function partyCameraAllowed(input: {
  localCameraEnabled: boolean;
  capacityKnown: boolean;
  advice: CallCapacityAdvice;
}): boolean {
  if (!input.localCameraEnabled) {
    return false;
  }
  if (input.capacityKnown) {
    return input.advice.support === "VIDEO_VOICE";
  }
  return input.advice.guestCount <= 1;
}

/** One line for the call overlay, or null when there is nothing to say. */
export function callCapacityNote(
  advice: CallCapacityAdvice,
  measured: boolean,
): string | null {
  if (advice.support === "VIDEO_VOICE") {
    return measured ? null : "Video is allowed by the conservative uplink default, not a measurement.";
  }
  return advice.reason;
}

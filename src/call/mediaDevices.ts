import { useEffect,useState } from "react";
export type CallDeviceInventory = {
  cameras: MediaDeviceInfo[];
  microphones: MediaDeviceInfo[];
  outputs?: MediaDeviceInfo[];
  available: boolean;
  errorCode?: "MP-CALL-001" | "MP-CALL-002";
};

export type CallDeviceKind = "microphone" | "camera";

/**
 * The user's chosen call devices. `null` means "system default", which is what
 * every device picker should say when nothing has been chosen — hard-coding a
 * deviceId that later disappears is how a call ends up with no audio.
 */
export type CallDevicePreferences = {
  microphoneId: string | null;
  cameraId: string | null;
};

export const DEFAULT_CALL_DEVICE_PREFERENCES: CallDevicePreferences = {
  microphoneId: null,
  cameraId: null,
};

export const CALL_DEVICE_PREFERENCE_STORAGE_KEY = "mp.call.devices.v1";

/**
 * Window event a device picker fires after saving a choice, carrying the new
 * `CallDevicePreferences` in `event.detail`. The call view owns the live
 * session, so it is the one that applies the swap.
 */
export const CALL_DEVICES_CHANGED_EVENT = "mp:call-devices-changed";

export function announceCallDevicePreferences(preferences: CallDevicePreferences): void {
  writeCallDevicePreferences(window.localStorage, preferences);
  window.dispatchEvent(
    new CustomEvent<CallDevicePreferences>(CALL_DEVICES_CHANGED_EVENT, { detail: preferences }),
  );
}

type ReadableStorage = Pick<Storage, "getItem"> | null | undefined;
type WritableStorage = Pick<Storage, "setItem"> | null | undefined;

/**
 * Device choices are a local preference, never synced: two devices in one room
 * have different hardware. Corrupt or unavailable storage falls back to the
 * system default rather than failing the call.
 */
export function readCallDevicePreferences(storage: ReadableStorage): CallDevicePreferences {
  if (!storage) {
    return { ...DEFAULT_CALL_DEVICE_PREFERENCES };
  }
  try {
    const raw = storage.getItem(CALL_DEVICE_PREFERENCE_STORAGE_KEY);
    if (!raw) {
      return { ...DEFAULT_CALL_DEVICE_PREFERENCES };
    }
    const parsed: unknown = JSON.parse(raw);
    if (typeof parsed !== "object" || parsed === null) {
      return { ...DEFAULT_CALL_DEVICE_PREFERENCES };
    }
    const record = parsed as { microphoneId?: unknown; cameraId?: unknown };
    return {
      microphoneId: typeof record.microphoneId === "string" ? record.microphoneId : null,
      cameraId: typeof record.cameraId === "string" ? record.cameraId : null,
    };
  } catch {
    return { ...DEFAULT_CALL_DEVICE_PREFERENCES };
  }
}

export function writeCallDevicePreferences(
  storage: WritableStorage,
  preferences: CallDevicePreferences,
): void {
  if (!storage) {
    return;
  }
  try {
    storage.setItem(CALL_DEVICE_PREFERENCE_STORAGE_KEY, JSON.stringify(preferences));
  } catch {
    // Storage that refuses the write (private mode, quota) only costs the
    // preference, not the call.
  }
}

/**
 * A stored deviceId outlives the hardware it names (unplugged headset, webcam
 * moved to another port). Resolving against the live inventory before
 * acquisition turns that into an honest "using the default device" signal
 * instead of an OverconstrainedError the user cannot act on.
 */
export function resolveCallDevicePreferences(
  preferences: CallDevicePreferences,
  inventory: CallDeviceInventory | null,
): { preferences: CallDevicePreferences; missing: CallDeviceKind[] } {
  if (!inventory || !inventory.available) {
    return { preferences, missing: [] };
  }
  const missing: CallDeviceKind[] = [];
  const microphoneIds = new Set(inventory.microphones.map((device) => device.deviceId));
  const cameraIds = new Set(inventory.cameras.map((device) => device.deviceId));
  const next: CallDevicePreferences = { ...preferences };
  if (next.microphoneId !== null && !microphoneIds.has(next.microphoneId)) {
    next.microphoneId = null;
    missing.push("microphone");
  }
  if (next.cameraId !== null && !cameraIds.has(next.cameraId)) {
    next.cameraId = null;
    missing.push("camera");
  }
  return { preferences: next, missing };
}

export type CallMediaIntent = {
  audio: boolean;
  video: boolean | MediaTrackConstraints;
};

/**
 * What the wire can carry for a call mode — the acquisition contract.
 * Driven by MODE only: PRD §41 toggles are local track.enabled flips,
 * so a camera enabled mid-session must already have a track to enable
 * (re-acquiring would need a renegotiation). The initial enabled state
 * is applied to the acquired tracks, not to this intent.
 */
export function buildCallMediaIntent(mode: "VIDEO_VOICE" | "VOICE_ONLY" | "OFF"): CallMediaIntent {
  if (mode === "OFF") {
    return {
      audio: false,
      video: false,
    };
  }

  return {
    audio: true,
    video:
      mode === "VIDEO_VOICE"
        ? {
            width: { ideal: 640, max: 640 },
            height: { ideal: 360, max: 360 },
            frameRate: { ideal: 15, max: 20 },
          }
        : false,
  };
}

/**
 * getUserMedia constraints for the call: the mode's intent plus the user's
 * device choice and the processing a voice call wants.
 *
 * `exact` deviceIds are deliberate — a picker that silently falls back to a
 * different microphone is lying about what the room hears — but acquisition
 * must retry without them when the device vanished (see
 * `acquireRealCallMedia`), otherwise a stale preference kills the call.
 *
 * echoCancellation / noiseSuppression / autoGainControl are constraints a
 * browser may ignore; they are requested, not guaranteed, and the report says
 * so per platform.
 */
export function buildCallMediaConstraints(
  mode: "VIDEO_VOICE" | "VOICE_ONLY" | "OFF",
  preferences: CallDevicePreferences = DEFAULT_CALL_DEVICE_PREFERENCES,
  overrides: { video?: MediaTrackConstraints | boolean; audio?: boolean } = {},
): MediaStreamConstraints {
  const intent = buildCallMediaIntent(mode);
  const wantsAudio = overrides.audio ?? intent.audio;
  if (!wantsAudio && !intent.video && !overrides.video) {
    return { audio: false, video: false };
  }

  const audio: MediaTrackConstraints | false = wantsAudio
    ? {
        ...(preferences.microphoneId === null
          ? {}
          : { deviceId: { exact: preferences.microphoneId } }),
        echoCancellation: true,
        noiseSuppression: true,
        autoGainControl: true,
      }
    : false;

  const baseVideo: MediaTrackConstraints | boolean =
    overrides.video === undefined ? intent.video : overrides.video;
  let video: MediaTrackConstraints | boolean;
  if (typeof baseVideo === "object") {
    video =
      preferences.cameraId === null
        ? baseVideo
        : { ...baseVideo, deviceId: { exact: preferences.cameraId } };
  } else {
    video = baseVideo;
  }

  return { audio, video };
}

/**
 * What a device toggle must do for hardware state to match the UI.
 *
 * `track.enabled = false` mutes a track but leaves the capture device open, so
 * the OS camera/microphone indicator stays lit while the UI says it is off.
 * Both toggles are privacy controls, so turning one off must RELEASE its
 * device, and turning it on must re-acquire it (or re-enable a track that is
 * still live).
 */
export type CallDeviceToggleAction = "release" | "enable-existing" | "acquire";

export function deviceToggleAction(
  hasLiveTrack: boolean,
  enabled: boolean,
): CallDeviceToggleAction {
  if (!enabled) {
    return "release";
  }
  return hasLiveTrack ? "enable-existing" : "acquire";
}

/** Camera-only re-acquisition for a mid-call toggle (never opens the mic). */
export function buildVideoOnlyConstraints(
  preferences: CallDevicePreferences = DEFAULT_CALL_DEVICE_PREFERENCES,
  video: MediaTrackConstraints | boolean = true,
): MediaStreamConstraints {
  return buildCallMediaConstraints("VIDEO_VOICE", preferences, { video, audio: false });
}

/** Microphone-only re-acquisition for a mid-call toggle (never opens the camera). */
export function buildAudioOnlyConstraints(
  preferences: CallDevicePreferences = DEFAULT_CALL_DEVICE_PREFERENCES,
): MediaStreamConstraints {
  return buildCallMediaConstraints("VOICE_ONLY", preferences);
}

export async function enumerateCallDevices(): Promise<CallDeviceInventory> {
  const runtimeNavigator = navigator as { mediaDevices?: MediaDevices };
  const mediaDevices = runtimeNavigator.mediaDevices;

  if (!mediaDevices) {
    return {
      cameras: [],
      microphones: [],
      available: false,
      errorCode: "MP-CALL-001",
    };
  }

  try {
    const devices = await mediaDevices.enumerateDevices();

    return {
      cameras: devices.filter((device) => device.kind === "videoinput"),
      microphones: devices.filter((device) => device.kind === "audioinput"),
      outputs: devices.filter((device)=>device.kind==="audiooutput"),
      available: true,
    };
  } catch {
    return {
      cameras: [],
      microphones: [],
      available: false,
      errorCode: "MP-CALL-002",
    };
  }
}


/** Refresh only while a device picker is visible; never request capture. */
export function useCallDeviceInventory(active:boolean){
  const [inventory,setInventory]=useState<CallDeviceInventory|null>(null);
  useEffect(()=>{
    if(!active)return;
    let live=true;
    const refresh=()=>{void enumerateCallDevices().then(value=>{if(live)setInventory(value);});};
    const devices=(navigator as {mediaDevices?:MediaDevices}).mediaDevices;
    refresh();devices?.addEventListener("devicechange",refresh);
    return()=>{live=false;devices?.removeEventListener("devicechange",refresh);};
  },[active]);
  return inventory;
}

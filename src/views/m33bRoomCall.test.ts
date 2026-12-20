import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { roomCallScope } from "../call/useRoomCall";
import { CinemaControls } from "../components/mp/CinemaControls";
import { providerRoomSnapshot } from "../test-ui/room-fixture-state";
import { cinemaModeShortcut } from "./CinemaView";

const action = () => undefined;
function dock(ghost: boolean, privacy: boolean) {
  return renderToStaticMarkup(createElement(CinemaControls, {
    visible: true, isPlaying: true, currentMs: 1000, durationMs: 2000,
    onSeekRelative: action, onTogglePlayback: action, playbackDisabled: false,
    microphoneEnabled: true, cameraEnabled: false, onToggleMicrophone: action,
    onToggleCamera: action, chatOpen: false, onToggleChat: action,
    onSendReaction: action, reactionTrayOpen: false, hasUnreadChat: true,
    socialControlsHidden: ghost || privacy, callTileHidden: false, onShowCallTile: action,
    isHost: true, sharedControls: true, onToggleSharedControls: action, onLeave: action,
    ghost, privacy, onMode: action,
  }));
}

describe("M33B room-owned call and cinema modes", () => {
  it("preserves room identity across lobby, readiness, cinema, lobby return and a browser route", () => {
    const snapshot = structuredClone(providerRoomSnapshot);
    snapshot.call.mode = "VIDEO_VOICE";
    const key = roomCallScope(snapshot);
    expect(key).not.toBe("");
    for (const screen of ["LOBBY", "READY_CHECK", "CINEMA", "LOBBY", "BROWSER"]) {
      snapshot.screen = screen;
      expect(roomCallScope(snapshot)).toBe(key);
    }
    snapshot.provider.mode = "GENERIC_LINK";
    snapshot.provider.providerId = null;
    snapshot.provider.url = null;
    expect(roomCallScope(snapshot)).toBe(key);
    snapshot.ghostMode = true;
    expect(roomCallScope(snapshot)).toBe(key);
    snapshot.privacyMode = true;
    expect(roomCallScope(snapshot)).toBe("");
    snapshot.privacyMode = false;
    const peer = snapshot.participants[1];
    if (!peer) throw new Error("fixture needs a second participant");
    peer.connected = false;
    expect(roomCallScope(snapshot)).toBe("");
    peer.connected = true;
    snapshot.sessionGeneration++;
    expect(roomCallScope(snapshot)).not.toBe(key);
    snapshot.room.active = false;
    expect(roomCallScope(snapshot)).toBe("");
  });

  it("keeps playback and mode recovery accessible without exposing social or unread indicators", () => {
    const ordinary = dock(false, false);
    expect(ordinary).toContain("cinema-control-dot");
    expect(ordinary).toContain("More cinema controls");
    expect(ordinary).toContain("Hide social overlays only");
    expect(ordinary).toContain("Hide overlays and switch off camera and microphone");
    for (const [ghost, privacy] of [[true, false], [true, true]] as const) {
      const view = dock(ghost, privacy);
      expect(view).toContain('aria-label="Pause"');
      expect(view).toContain("More cinema controls");
      expect(view).toContain("Privacy Mode");
      for (const testId of ["cinema-chat-btn", "cinema-mic-btn", "cinema-call-btn",
        "cinema-camera-btn", "cinema-react-btn", "cinema-control-dot"]) {
        expect(view).not.toContain(testId);
      }
    }
  });

  it("matches scoped macOS and Windows shortcuts, but not ordinary typing", () => {
    const base = { metaKey: false, ctrlKey: false, shiftKey: false, key: "m" };
    expect(cinemaModeShortcut(base)).toBeNull();
    expect(cinemaModeShortcut({ ...base, metaKey: true })).toBeNull();
    expect(cinemaModeShortcut({ ...base, metaKey: true, shiftKey: true, key: "M" })).toBe("ghost");
    expect(cinemaModeShortcut({ ...base, ctrlKey: true, shiftKey: true, key: "P" })).toBe("privacy");
  });
});

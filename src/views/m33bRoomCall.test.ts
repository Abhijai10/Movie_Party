import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { roomCallScope } from "../call/useRoomCall";
import { CallTile } from "../overlays/CallTile";
import { clampCallTilePosition, createCallTileSessionState } from "../overlays/callTileState";
import { CinemaControls } from "../components/mp/CinemaControls";
import { providerRoomSnapshot } from "../test-ui/room-fixture-state";
import { RoomModeControls, roomModeShortcut } from "../components/mp/RoomModeControls";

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
    // The direct and local routes share native playback. Selecting an
    // official embed or manual website never changes the room call owner.
    for (const route of ["LOCAL_PERFECT", "DIRECT_VIDEO", "PROVIDER_SYNC", "MANUAL_WEBSITE"]) {
      snapshot.provider.mode = route;
      snapshot.provider.providerId = route === "PROVIDER_SYNC" ? "youtube" : null;
      snapshot.provider.url = null;
      expect(roomCallScope(snapshot)).toBe(key);
    }
    snapshot.ghostMode = true;
    expect(roomCallScope(snapshot)).toBe(key);
    snapshot.privacyMode = true;
    expect(roomCallScope(snapshot)).toBe("");
    snapshot.privacyMode = false;
    snapshot.call.captureRevision = (snapshot.call.captureRevision ?? 0) + 2;
    expect(roomCallScope(snapshot)).not.toBe(key);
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
    expect(ordinary).toContain("cinema-mic-btn");
    expect(ordinary).not.toContain("More cinema controls");
    for (const [ghost, privacy] of [[true, false], [true, true]] as const) {
      const view = dock(ghost, privacy);
      expect(view).toContain('aria-label="Pause"');
      const toolbar = renderToStaticMarkup(createElement(RoomModeControls, {
        fullscreen: true, modes: { active: true, inRoom: true, ghost: !privacy, privacy,
          pending: false, notice: "", change: action },
      }));
      expect(toolbar).toContain('aria-label="Toggle Movie Party fullscreen"');
      expect(toolbar).toContain(privacy ? 'aria-label="Exit Privacy Mode"' : 'aria-label="Exit Ghost Mode"');
      expect(toolbar).toContain('aria-keyshortcuts="Control+Shift+P Meta+Shift+P"');
      expect(toolbar).toContain('aria-pressed="true"');
      for (const testId of ["cinema-chat-btn", "cinema-mic-btn", "cinema-call-btn",
        "cinema-camera-btn", "cinema-react-btn", "cinema-control-dot"]) {
        expect(view).not.toContain(testId);
      }
    }
  });

  it("renders the existing receiver's real track instead of relying on the room roster", () => {
    const track = { readyState: "live", muted: false };
    const stream = { getVideoTracks: () => [track], getAudioTracks: () => [] } as unknown as MediaStream;
    const props = {
      remoteConnected: true, remoteStream: stream, localStream: null, peerName: "Demo participant",
      session: createCallTileSessionState(), onSessionChange: action,
    };
    expect(renderToStaticMarkup(createElement(CallTile, props))).toContain("camera-remote-video");
    track.muted = true;
    const view = renderToStaticMarkup(createElement(CallTile, props));
    expect(view).not.toContain("camera-remote-video");
    expect(view).toContain("Demo participant camera off");
  });

  it("keeps a floating call tile below the mode controls and above the playback dock", () => {
    const viewport = { width: 800, height: 480 };
    const tile = { width: 220, height: 190 };
    expect(clampCallTilePosition({ x: 530, y: 24 }, viewport, tile, 132, 52).y).toBe(64);
    expect(clampCallTilePosition({ x: 530, y: 460 }, viewport, tile, 132, 52).y).toBe(146);
  });

  it("matches scoped macOS and Windows shortcuts, but not ordinary typing", () => {
    const base = { metaKey: false, ctrlKey: false, shiftKey: false, key: "m" };
    expect(roomModeShortcut(base)).toBeNull();
    expect(roomModeShortcut({ ...base, metaKey: true })).toBeNull();
    expect(roomModeShortcut({ ...base, metaKey: true, shiftKey: true, key: "M" })).toBe("ghost");
    expect(roomModeShortcut({ ...base, ctrlKey: true, shiftKey: true, key: "P" })).toBe("privacy");
  });
});

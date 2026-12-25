// Local two-renderer acceptance only. No real accounts, camera, microphone or remote services.
import { createRoot } from "react-dom/client";
import { useState, useCallback, useEffect } from "react";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useRoomCall } from "../call/useRoomCall";
import { useRoomChat } from "../chat/useRoomChat";
import { RoomCallAudio } from "../call/RoomCallAudio";
import { CinemaView } from "../views/CinemaView";
import { LobbyView } from "../views/LobbyView";
import { ReadyCheckView } from "../views/ReadyCheckView";
import { RoomModeControls, useRoomModes } from "../components/mp/RoomModeControls";
import { MotionProvider } from "../components/mp/MotionProvider";
import { createCallTileSessionState } from "../overlays/callTileState";
import { providerRoomSnapshot } from "./room-fixture-state";
import type { AppSnapshot } from "../backend/appRuntime";
import "../styles.css";
const self = new URLSearchParams(location.search).get("side") === "guest" ? "guest" : "host";
const other = self === "host" ? "guest" : "host";
const wire = new BroadcastChannel("movie-party-m36c-local-call");
let s: AppSnapshot = {
  ...structuredClone(providerRoomSnapshot),
  providerContent: null,
  provider: { ...providerRoomSnapshot.provider, providerId: null, url: null },
  room: { ...providerRoomSnapshot.room, role: self === "host" ? "HOST" : "GUEST", active: false },
  participants: structuredClone(providerRoomSnapshot.participants).sort((a) =>
    a.id === self ? -1 : 1,
  ),
  call: {
    ...providerRoomSnapshot.call,
    mode: "VIDEO_VOICE",
    captureRevision: 1,
    camera: { ...providerRoomSnapshot.call.camera, enabled: false },
  },
};
const emit = () => {
  s = { ...s, revision: s.revision + 1 };
  window.dispatchEvent(new Event("state"));
  return s;
};
let seq = 0;
type Signal = AppSnapshot["callSignals"][number];
wire.onmessage = ({ data }: { data: Signal }) => {
  s = { ...s, callSignals: [...s.callSignals, { ...data, sequence: ++seq }].slice(-256) };
  emit();
};
mockWindows("main");
mockIPC(
  (name, args) => {
    const a = args as {
      signal?: Signal;
      enabled?: boolean;
      connected?: boolean;
      sessionGeneration?: number;
      captureRevision?: number;
    };
    if (name === "playback_tracks")
      return { audio: [], subtitles: [], selectedAudio: null, selectedSubtitle: null };
    if (name === "allowed_reactions") return ["😂", "❤️", "😮", "🔥", "😭", "👏"];
    if (name === "submit_call_signal" && a.signal) {
      if (
        a.sessionGeneration !== s.sessionGeneration ||
        a.captureRevision !== s.call.captureRevision
      )
        throw Error("stale");
      wire.postMessage({
        ...a.signal,
        fromDeviceId: self,
        toDeviceId: other,
        createdHostTimeUs: performance.now(),
      });
    }
    if (name === "set_privacy_mode") {
      s = {
        ...s,
        privacyMode: !!a.enabled,
        call: {
          ...s.call,
          captureRevision: (s.call.captureRevision ?? 0) + 1,
          camera: { ...s.call.camera, enabled: false },
          microphone: { enabled: false },
        },
        callSignals: [],
      };
      return emit();
    }
    if (name === "set_ghost_mode") {
      s = { ...s, ghostMode: !!a.enabled };
      return emit();
    }
    if (name === "set_camera_enabled")
      s = {
        ...s,
        call: {
          ...s.call,
          camera: a.enabled
            ? {
                enabled: true,
                tier: "B",
                width: 320,
                height: 180,
                fps: 15,
                targetBitrateBps: 180_000,
              }
            : { ...providerRoomSnapshot.call.camera, enabled: false },
        },
      };
    if (name === "set_microphone_enabled")
      s = { ...s, call: { ...s.call, microphone: { enabled: !!a.enabled } } };
    if (name === "observed_call_connection")
      s = { ...s, call: { ...s.call, connected: !!a.connected } };
    if (
      [
        "submit_call_signal",
        "set_camera_enabled",
        "set_microphone_enabled",
        "observed_call_connection",
      ].includes(name)
    )
      return emit();
    return s;
  },
  { shouldMockEvents: true },
);
const noop = () => {};
function Fixture() {
  const [snap, set] = useState(s),
    [tile, setTile] = useState(() => createCallTileSessionState());
  useEffect(() => {
    const changed = () => {
      set(s);
    };
    window.addEventListener("state", changed);
    return () => {
      window.removeEventListener("state", changed);
    };
  }, []);
  const apply = useCallback((v: AppSnapshot) => {
    if (v.revision < s.revision) return false;
    set(v);
    return true;
  }, []);
  const call = useRoomCall(snap, apply),
    chat = useRoomChat(snap, set),
    modes = useRoomModes(snap, set, call.suspend);
  function stage(next: string) {
    if (next === "connect") s = { ...s, room: { ...s.room, active: true } };
    if (["LOBBY", "READY", "CINEMA"].includes(next)) s = { ...s, screen: next };
    if (next === "buffer" || next === "pause")
      s = { ...s, sync: { ...s.sync, roomState: next === "buffer" ? "BUFFERING" : "PAUSED" } };
    if (next === "replace")
      s = {
        ...s,
        directVideo: {
          ...s.directVideo,
          title: "Generated source replacement",
          mediaId: "second",
        } as NonNullable<AppSnapshot["directVideo"]>,
      };
    emit();
  }
  return (
    <>
      <nav data-testid="fixture-stages">
        {["connect", "LOBBY", "READY", "CINEMA", "buffer", "pause", "replace"].map((n) => (
          <button
            key={n}
            data-stage={n}
            onClick={() => {
              stage(n);
            }}
          >
            {n}
          </button>
        ))}
      </nav>
      <output
        id="proof"
        data-screen={snap.screen}
        data-mic={String(call.mic)}
        data-cam={String(call.camera)}
        data-pending={String(call.pendingMic || call.pendingCamera)}
        data-native-mic={String(snap.call.microphone.enabled)}
        data-native-cam={String(snap.call.camera.enabled)}
        data-state={call.peers[0]?.state ?? "none"}
        data-audio={
          call.peers[0]?.stream.getAudioTracks().filter((t) => t.readyState === "live" && !t.muted)
            .length ?? 0
        }
        data-video={
          call.peers[0]?.stream.getVideoTracks().filter((t) => t.readyState === "live" && !t.muted)
            .length ?? 0
        }
        data-local={call.localStream?.id ?? ""}
      />
      {snap.screen !== "CINEMA" && <RoomModeControls modes={modes} />}
      <RoomCallAudio peers={call.peers} listening={call.listening} />
      {snap.screen === "LOBBY" ? (
        <LobbyView
          snapshot={snap}
          chat={chat}
          call={call}
          onBack={noop}
          onReady={() => {
            stage("READY");
          }}
          onCinema={() => {
            stage("CINEMA");
          }}
          onToggleSharedControls={noop}
          onSnapshot={set}
          callTileSession={tile}
          onCallTileSessionChange={setTile}
        />
      ) : snap.screen === "READY" ? (
        <ReadyCheckView
          snapshot={snap}
          call={call}
          onRequestCountdown={noop}
          onStarted={noop}
          onBack={() => {
            stage("LOBBY");
          }}
          callTileSession={tile}
          onCallTileSessionChange={setTile}
        />
      ) : (
        <CinemaView
          roomModes={<RoomModeControls modes={modes} fullscreen />}
          snapshot={snap}
          chat={chat}
          onSnapshot={set}
          onLeave={() => {
            stage("LOBBY");
          }}
          callTileSession={tile}
          onCallTileSessionChange={setTile}
          call={call}
        />
      )}
    </>
  );
}
const root = document.getElementById("root");
if (!root) throw Error("Missing fixture root");
createRoot(root).render(
  <MotionProvider>
    <Fixture />
  </MotionProvider>,
);

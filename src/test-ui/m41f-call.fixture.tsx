// Owned three-renderer star fixture. Real production React, capture lifecycle and browser WebRTC;
// synthetic native state/relay only. No actual camera, microphone, user account or non-loopback candidate.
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
const requested = new URLSearchParams(location.search).get("side");
const self = requested === "guest" || requested === "third" ? requested : "host";
const other = self === "host" ? "guest" : "host";
const wire = new BroadcastChannel("movie-party-m41f-owned-fixture");
const member = (id: string) => ({
  role:id==="host"?"HOST":"GUEST",connected:true,mediaReady:false,cameraEnabled:false,microphoneEnabled:false,bufferAheadMs:0,
  id, displayName: id === "third" ? "Third fixture" : id === "host" ? "Host fixture" : "Guest fixture",
});
let s: AppSnapshot = {
  ...structuredClone(providerRoomSnapshot),
  providerContent: null,
  provider: { ...providerRoomSnapshot.provider, providerId: null, url: null, mode: "LOCAL_PERFECT" },
  room: { ...providerRoomSnapshot.room, role: self === "host" ? "HOST" : "GUEST", active: false,
    partyCapacity:{guests:3,perGuestBps:1500000,uplinkBps:100000000,measured:false,source:"hostConfigured",measuredAgeMs:null,seatCeiling:4} },
  participants: [member(self), member(other)],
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
let ghostBeforePrivacy=false,fullscreen=false;
type Signal = AppSnapshot["callSignals"][number];
type Wire = { kind: "signal"; signal: Signal } | { kind: "third"; active: boolean };
const saved: Signal[] = [];
let filteredIce=0, received=0;
const oldSignals = () => {saved.slice(-12).forEach(signal=>{wire.postMessage({kind:"signal",signal});});};
const proof = { oldSignals, counts:()=>({filteredIce,received,saved:saved.length}) };
Object.assign(window,{m41fFixture:proof});
function allowLoopbackCandidate(candidate: string) {
  const address=candidate.split(/\s+/)[4];
  return address === "127.0.0.1" || address === "::1";
}
function permitted(signal: Signal) {
  const body=JSON.parse(signal.data) as {candidate?:string;sdp?:string};
  if (signal.signalType==="ICE" && !allowLoopbackCandidate(body.candidate??"")) {filteredIce++;return false;}
  if(body.sdp && body.sdp.split(/\r?\n/).some(line=>line.startsWith("a=candidate:")&&!allowLoopbackCandidate(line.slice(2)))) throw Error("Non-loopback SDP in fixture");
  return true;
}
wire.onmessage = ({ data }: { data: Wire }) => {
  if(data.kind==="third"){
    if(self==="host"){
      s={...s,participants:[member("host"),member("guest"),...(data.active?[member("third")]:[])]};
      emit();
    }
    return;
  }
  const signal=data.signal;
  if(signal.toDeviceId!==self || !s.room.active || s.privacyMode || !permitted(signal))return;
  received++;
  s = { ...s, callSignals: [...s.callSignals, { ...signal, sequence: ++seq }].slice(-256) };
  emit();
};
mockWindows("main");
mockIPC(
  (name, args) => {
    const a = args as {
      signal?: Signal;
      enabled?: boolean;
      value?: boolean;
      connected?: boolean;
      toDeviceId?: string;
      sessionGeneration?: number;
      captureRevision?: number;
    };
    if(name==="plugin:window|is_fullscreen")return fullscreen;
    if(name==="plugin:window|set_fullscreen"){fullscreen=!!a.value;window.dispatchEvent(new Event("fixture-fullscreen"));return null;}
    if (name === "playback_tracks")
      return { audio: [], subtitles: [], selectedAudio: null, selectedSubtitle: null };
    if (name === "allowed_reactions") return ["😂", "❤️", "😮", "🔥", "😭", "👏"];
    if (name === "submit_call_signal" && a.signal) {
      if (
        s.privacyMode || !s.room.active || a.sessionGeneration !== s.sessionGeneration ||
        a.captureRevision !== s.call.captureRevision
      )
        throw Error("stale");
      const signal={...a.signal,fromDeviceId:self,toDeviceId:a.toDeviceId,createdHostTimeUs:performance.now()};
      if(!s.participants.some(p=>p.id===a.toDeviceId&&p.id!==self))throw Error("invalid target");
      if(permitted(signal)){
        saved.push(signal);
        wire.postMessage({kind:"signal",signal});
      }
    }
    if (name === "authorize_call_capture" && (s.privacyMode || a.sessionGeneration!==s.sessionGeneration || a.captureRevision!==s.call.captureRevision)) throw Error("stale");
    if (name === "set_privacy_mode") {
      if(a.sessionGeneration!==s.sessionGeneration)throw Error("stale");
      if(a.enabled)ghostBeforePrivacy=s.ghostMode;
      s = {
        ...s,
        privacyMode: !!a.enabled,
        ghostMode: !!a.enabled||ghostBeforePrivacy,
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
    if(["set_camera_enabled","set_microphone_enabled","observed_call_connection"].includes(name) && (a.captureRevision!==s.call.captureRevision || a.sessionGeneration!==s.sessionGeneration || s.privacyMode))throw Error("stale");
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
    if (next === "connect" || next === "rejoin") {
      s = { ...s, room: { ...s.room, active: true } };
      if(self==="third")wire.postMessage({kind:"third",active:true});
    }
    if(next==="leave"){
      s={...s,sessionGeneration:s.sessionGeneration+1,room:{...s.room,active:false},callSignals:[]};
      if(self==="third")wire.postMessage({kind:"third",active:false});
    }
    if(next==="degrade")s={...s,network:{...s.network,connected:false}};
    if(next==="recover")s={...s,network:{...s.network,connected:true}};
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
        {["connect", "LOBBY", "READY", "CINEMA", "buffer", "pause", "replace","degrade","recover","leave","rejoin"].map((n) => (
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
        data-ghost={String(snap.ghostMode)}
        data-privacy={String(snap.privacyMode)}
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
      <div id="f-pairs">{call.peers.map(peer=><output key={peer.deviceId} data-peer={peer.deviceId}
        data-state={peer.state} data-stream={peer.stream.id} data-audio-track={peer.stream.getAudioTracks()[0]?.id??""} data-audio={peer.stream.getAudioTracks().filter(t=>t.readyState==="live"&&!t.muted).length}
        data-video={peer.stream.getVideoTracks().filter(t=>t.readyState==="live"&&!t.muted).length} />)}</div>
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

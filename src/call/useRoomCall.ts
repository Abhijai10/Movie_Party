import { optionalCallStatsInterval, usePerformancePreset } from "../app/performancePreset";
import { useCallback, useEffect, useLayoutEffect, useRef, useState } from "react";
import { authorizeCallCapture, observedCallConnection, setCameraEnabled, setMicrophoneEnabled, submitCallSignal, type AppSnapshot } from "../backend/appRuntime";
import { callCapacityAdvice, callCapacityNote, partyCameraAllowed } from "./callCapacity";
import { CALL_DEVICES_CHANGED_EVENT, readCallDevicePreferences, type CallDevicePreferences } from "./mediaDevices";
import { useCallListening,idleListening } from "./listening";
import { startPeerMesh, type MeshSignal, type PeerCallView, type PeerMesh } from "./peerMesh";

type Kind = "audio" | "video";
type Vote = { scope: string; camera: boolean; microphone: boolean };
type Lease = { scope: string; controller: AbortController; mesh?: PeerMesh };
const blank = { scope: "", camera: false, microphone: false };
const idle: PeerCallView[] = [];
const cameraControl = (kind: Kind) => kind === "video" ? setCameraEnabled : setMicrophoneEnabled;

export function roomCallScope(snapshot: AppSnapshot | null): string {
  if (!snapshot?.room.active || !snapshot.room.roomId || !snapshot.participants[0]?.id ||
      !snapshot.participants.slice(1).some((p) => p.connected) ||
      snapshot.privacyMode || snapshot.call.mode === "OFF") return "";
  return [snapshot.room.roomId, snapshot.sessionGeneration, snapshot.participants[0].id,
    snapshot.call.mode, snapshot.call.captureRevision ?? 0].join(":");
}

export function useRoomCall(snapshot: AppSnapshot | null, apply: (value: AppSnapshot) => boolean) {
  const scope = roomCallScope(snapshot);
  const statsIntervalMs = optionalCallStatsInterval(usePerformancePreset());
  const owner = useRef<Lease | null>(null);
  const current = useRef({ scope, snapshot });
  const desired = useRef<Vote>(blank);
  const published = useRef({audio:false,video:false});
  const pending = useRef(new Map<Kind, object>());
  const privacyEntry = useRef<object | null>(null);
  const cursor = useRef<{ scope: string; tail?: AppSnapshot["callSignals"][number]; processed: number }>({
    scope: "",
    processed: 0,
  });
  const [peers, setPeers] = useState(idle);
  const [localStream, setLocalStream] = useState<MediaStream | null>(null);
  const [notice, setNotice] = useState("");
  const [live, setLive] = useState(false);
  const [capture, setCapture] = useState({scope:"", audio:false, video:false});
  const [requestStatus, setRequestStatus] = useState({audio:false,video:false});
  const measure = useCallback((active: Lease) => {
    if (owner.current !== active || !active.mesh || active.controller.signal.aborted) return;
    const tracks = active.mesh.localStream.getTracks();
    const activeKind = (kind: Kind) => tracks.some(t => t.kind === kind && t.readyState === "live" && t.enabled);
    const audio = activeKind("audio"), video = activeKind("video");
    const snap=current.current.snapshot;
    if(snap) for(const kind of ["audio","video"] as const) {
      const measured=kind==="audio"?audio:video;
      const wanted=desired.current.scope===active.scope && desired.current[kind==="audio"?"microphone":"camera"];
      const enabled=measured && wanted;
      if(published.current[kind]===enabled)continue;
      published.current[kind]=enabled;
      void cameraControl(kind)(enabled,snap.sessionGeneration,snap.call.captureRevision??0).then(next=>{
        if(owner.current===active && current.current.scope===active.scope && published.current[kind]===enabled)apply(next);
      }).catch(()=>{
        if(owner.current!==active || current.current.scope!==active.scope)return;
        published.current[kind]=false;
        if(enabled){const next={...desired.current,scope:active.scope,[kind==="audio"?"microphone":"camera"]:false};desired.current=next;showVote(next);setNotice("Could not confirm the device. It was turned off.");}
      });
    }
    setCapture(old => old.scope === active.scope && old.audio === audio && old.video === video ? old : {scope:active.scope,audio,video});
  }, [apply]);
  const [retry, setRetry] = useState(0);
  const failedScope = useRef("");
  const self = snapshot?.participants[0]?.id;
  const members = (snapshot?.participants ?? []).filter((p) => p.id !== self && p.connected);
  const listening=useCallListening(scope,members.map(p=>p.id));
  const membership = members.map((p) => [p.id, p.role]).join(",");
  const capacity = snapshot?.room.partyCapacity;
  const advice = callCapacityAdvice({
    uplinkBps: capacity?.uplinkBps ?? null, perGuestBps: capacity?.perGuestBps ?? 1_500_000,
    guestCount: members.filter((p) => p.role === "GUEST").length + (snapshot?.room.role === "GUEST" ? 1 : 0),
    cameraBps: snapshot?.call.camera.targetBitrateBps ?? 0, measured: capacity?.measured ?? false,
  });
  const [vote, showVote] = useState(blank);
  const mic = vote.scope === scope && !!scope && vote.microphone;
  const camera = vote.scope === scope && !!scope && vote.camera;
  const effectiveCamera = partyCameraAllowed({
    localCameraEnabled: camera,
    capacityKnown: capacity != null, advice,
  });
  const tier = snapshot?.call.camera;
  const tierKey = tier && [tier.tier, tier.width, tier.height, tier.fps, tier.targetBitrateBps].join(":");

  function publishVote(next: Vote) {
    desired.current = next;
    showVote(next);
  }

  function shut() {
    const active = owner.current;
    owner.current = null;
    active?.controller.abort();
    active?.mesh?.close();
    setLive(false);
    setPeers(idle);
    setLocalStream(null);
    setCapture({scope:"",audio:false,video:false});
    setRequestStatus({audio:false,video:false});
    published.current={audio:false,video:false};
  }

  function stopCapture() {
    pending.current.clear();
    publishVote(blank);
    shut();
  }

  function suspend() {
    const attempt = {};
    privacyEntry.current = attempt;
    stopCapture();
    return () => {
      if (privacyEntry.current !== attempt) return;
      privacyEntry.current = null;
      // A failed command leaves the room public, but reopening the lease
      // must still be receive-only. No previous capture intent survives.
      setRetry((n) => n + 1);
    };
  }

  useLayoutEffect(() => {
    current.current = { scope, snapshot };
  }, [scope, snapshot]);

  useLayoutEffect(() => {
    if (desired.current.scope !== scope) stopCapture();
    setNotice("");
    // Do not restart acquisition for movie, provider, navigation or roster changes.
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope]);

  useEffect(() => {
    const value = current.current.snapshot;
    if (!scope || !value || !self || privacyEntry.current) return;
    const generation = value.sessionGeneration;
    const captureRevision = value.call.captureRevision ?? 0;
    const controller = new AbortController();
    const active: Lease = { scope, controller };
    owner.current = active;
    const isCurrent = () => !privacyEntry.current && owner.current === active && current.current.scope === scope;
    let timer: number | undefined;
    let lastConnected: boolean | null = null;
    function captureEnded(kind: Kind) {
      if (!isCurrent()) return;
      pending.current.delete(kind);
      setRequestStatus(old=>({...old,[kind]:false}));
      measure(active);
      setNotice("The device is off. Check its connection and permissions, then turn it on again.");
      publishVote({ ...desired.current, scope, [kind === "audio" ? "microphone" : "camera"]: false });
      void cameraControl(kind)(false, generation, captureRevision).then((next) => {
        if (isCurrent()) apply(next);
      }).catch(() => undefined);
    }
    void startPeerMesh({
      selfId: self, role: value.room.role === "HOST" ? "HOST" : "GUEST",
      mode: value.call.mode, microphoneEnabled: false, cameraEnabled: false, explicitDevices: true,
      roomIdentity: value.room.roomId ?? undefined,
      preferences: readCallDevicePreferences(window.localStorage), signal: controller.signal,
      onDeviceEnded: captureEnded,
      onSignal(deviceId, signal) {
        if (!isCurrent()) return;
        void submitCallSignal(signal, deviceId, generation, captureRevision).then((next) => {
          if (isCurrent()) apply(next);
        }).catch(() => undefined);
      },
      onPeersChange() {
        if (isCurrent() && active.mesh) {
          measure(active);
          const view = active.mesh.peers();
          const connected=view.some(p=>p.state==="connected");
          if(connected!==lastConnected) {lastConnected=connected;void observedCallConnection(connected,generation,captureRevision).then(next=>{if(isCurrent() && lastConnected===connected) apply(next);}).catch(()=>undefined);}
          setPeers(view);
          setLocalStream(active.mesh.localStream);
          if (view.some((p) => p.state === "failed"))
            setNotice("A call connection was interrupted. Movie playback continues.");
        }
      },
      onLocalCaptureChange(result) {
        if (!isCurrent()) return;
        measure(active);
        if (result.mediaErrorCode) setNotice("Camera or microphone access is off. Check system permissions and turn it on again.");
        else if (result.deviceFallback) setNotice("Device disconnected. Using the system default.");
      },
    }).then((mesh) => {
      if (!isCurrent()) { mesh.close(); return; }
      active.mesh = mesh;
      measure(active);
      failedScope.current = "";
      setLocalStream(mesh.localStream);
      setLive(true);
    }).catch(() => {
      if (!isCurrent()) return;
      setNotice("Call unavailable. Movie playback continues.");
      if (failedScope.current !== scope) {
        failedScope.current = scope;
        timer = window.setTimeout(() => { setRetry((n) => n + 1); }, 1500);
      }
    });
    return () => {
      window.clearTimeout(timer);
      controller.abort();
      active.mesh?.close();
      if (owner.current === active) owner.current = null;
    };
  }, [scope, self, retry, apply, measure]);

  useEffect(() => {
    if (!live || !owner.current?.mesh) return;
    owner.current.mesh.reconcile(members.map((p) => ({
      deviceId: p.id, role: p.role === "HOST" ? "HOST" : "GUEST",
    })));
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [scope, membership, live]);

  useEffect(() => {
    if (!snapshot) return;
    const signals = snapshot.callSignals;
    const identity = `${String(snapshot.sessionGeneration)}:${snapshot.room.roomId ?? ""}:${String(snapshot.call.captureRevision ?? 0)}`;
    const before = cursor.current;
    const same = (signal: AppSnapshot["callSignals"][number]) => before.tail &&
      signal.createdHostTimeUs === before.tail.createdHostTimeUs && signal.data === before.tail.data &&
      signal.fromDeviceId === before.tail.fromDeviceId;
    const priorTail = signals[before.processed - 1];
    const sequence = before.scope === identity ? before.tail?.sequence : undefined;
    const start = sequence !== undefined
      ? signals.findIndex(signal => (signal.sequence ?? 0) > sequence)
      : before.scope === identity && before.processed > 0
      ? (priorTail && same(priorTail)
        ? before.processed : signals.findIndex(same) + 1) : 0;
    const mesh = owner.current?.mesh;
    // While starting, hold arrivals for that exact room; while off/private,
    // advance so old offers and ICE cannot be replayed after capture closes.
    if (!mesh && scope) return;
    cursor.current = { scope: identity, processed: signals.length, tail: signals.at(-1) };
    if (!mesh) return;
    if (sequence !== undefined && (signals[0]?.sequence ?? 0) > sequence + 1) mesh.resyncBindings();
    const seated = new Set(members.map((member) => member.id));
    for (const signal of start < 0 ? [] : signals.slice(start)) {
      const kind = signal.signalType;
      if (!signal.fromDeviceId || !seated.has(signal.fromDeviceId) ||
          (signal.toDeviceId && signal.toDeviceId !== self) ||
          !["OFFER", "ANSWER", "ICE", "RENEGOTIATE"].includes(kind)) continue;
      mesh.applySignal({ ...signal, fromDeviceId: signal.fromDeviceId,
        signalType: kind as MeshSignal["signalType"] });
    }
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [snapshot?.callSignals, scope, live, membership, self]);

  useEffect(() => {
    owner.current?.mesh?.setLocalTracksEnabled(effectiveCamera, mic);
  }, [scope, effectiveCamera, mic, live]);

  useEffect(() => {
    if (tier) void owner.current?.mesh?.applyCameraTier(tier);
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [tierKey, live]);

  useEffect(() => {
    if (!live) return;
    const settings = (event: Event) => {
      const next = (event as CustomEvent<CallDevicePreferences | undefined>).detail;
      void owner.current?.mesh?.setPreferences(next ?? readCallDevicePreferences(window.localStorage));
    };
    const timer = window.setInterval(() => {
      const active = owner.current;
      if (!active?.mesh) return;
      void active.mesh.sampleStats().then(() => {
        if (owner.current === active && active.mesh) setPeers(active.mesh.peers());
      });
    }, statsIntervalMs);
    window.addEventListener(CALL_DEVICES_CHANGED_EVENT, settings);
    const devices = (navigator as { mediaDevices?: MediaDevices }).mediaDevices;
    devices?.addEventListener("devicechange", settings);
    return () => {
      window.removeEventListener(CALL_DEVICES_CHANGED_EVENT, settings);
      devices?.removeEventListener("devicechange", settings);
      window.clearInterval(timer);
    };
  }, [live, statsIntervalMs]);

  function toggle(kind: Kind) {
    if (!scope || !snapshot || privacyEntry.current || current.current.scope !== scope) return;
    if(pending.current.has(kind)){
      // Withdrawal before native authorization returns cannot start a late track.
      pending.current.delete(kind);
      setRequestStatus(old=>({...old,[kind]:false}));
      return;
    }
    const field = kind === "audio" ? "microphone" : "camera";
    const enabled = !desired.current[field];
    if (enabled && kind === "video" && snapshot.call.mode !== "VIDEO_VOICE") return;
    if (!owner.current) setRetry((n) => n + 1);
    const request = {};
    pending.current.set(kind, request);
    setRequestStatus(old=>({...old,[kind]:enabled}));
    if (!enabled) {
      publishVote({ ...desired.current, scope, [field]: false });
      owner.current?.mesh?.setLocalTracksEnabled(kind === "video" ? false : effectiveCamera, kind === "audio" ? false : mic);
    }
    const generation=snapshot.sessionGeneration, revision=snapshot.call.captureRevision??0;
    // Authorization grants an acquisition attempt, not a live-device indication.
    // Only actual live tracks above publish the native active flag.
    const permission=enabled?authorizeCallCapture(kind,generation,revision):cameraControl(kind)(false,generation,revision);
    void permission.then((next) => {
      if (pending.current.get(kind) !== request || current.current.scope !== scope) return;
      // A newer unrelated room event can outrun this receipt. Apply only ordered
      // snapshots; settle this exact device intent independently of that event.
      apply(next);
      const accepted = !next.privacyMode && (kind === "audio" ? next.call.mode!=="OFF" : next.call.mode==="VIDEO_VOICE");
      publishVote({ ...desired.current, scope, [field]: enabled && accepted });
    }).catch(() => {
      if (pending.current.get(kind) === request) setNotice("The device did not change. Please try again.");
    }).finally(() => {
      if (pending.current.get(kind) === request) {pending.current.delete(kind);setRequestStatus(old=>({...old,[kind]:false}));}
    });
  }

  return { peers: scope && live ? peers : idle, localStream: scope && live ? localStream : null,
    notice, available: !!scope,
    camera: !!scope && capture.scope===scope && capture.video, mic: !!scope && capture.scope===scope && capture.audio,
    pendingCamera: !!scope && (requestStatus.video || (effectiveCamera && !capture.video)),
    pendingMic: !!scope && (requestStatus.audio || (mic && !capture.audio)),
    toggle,suspend,listening,
    capacityNote: capacity == null ? null : callCapacityNote(advice, capacity.measured) };
}

export type RoomCall = ReturnType<typeof useRoomCall>;
export const idleRoomCall: RoomCall = { peers: idle, localStream: null, notice: "", available: false,
  camera: false, mic: false, pendingCamera:false, pendingMic:false, toggle: () => undefined, suspend: () => () => undefined, listening:idleListening,capacityNote: null };

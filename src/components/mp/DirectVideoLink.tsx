import { useLayoutEffect, useMemo, useRef, useState } from "react";
import { cancelDirectCheck, supplyDirectVideo, type AppSnapshot, type ExactProgress } from "../../backend/appRuntime";
import { exactCost } from "../../providers/pasteLink";
import { VideoLinkForm } from "./VideoLinkForm";
import { createDirectCheckUi, emptyDirectCheckView } from "./directCheckUi";

export function DirectCheckProgress({ progress }: { progress?: ExactProgress }) {
  if (!progress) return null;
  const mb=(bytes:number)=>(bytes/1e6).toFixed(1);
  return <p role="status" className="mp-text-muted text-xs mt-2">
    {progress.playlistIndex
      ? `Indexed ${progress.playlistIndex.join(" / ")} fragments · sampled · ${String(Math.ceil(progress.elapsedMs/1000))}s / 180s limit`
      : `${mb(progress.verifiedBytes)} / ${mb(progress.totalBytes)} MB hashed · ${mb(progress.measuredBytesPerSecond*8)} Mbps · ~${String(progress.estimatedSeconds)}s left (120s limit)`}
  </p>;
}
export function DirectVideoLink({ room, sessionGeneration, onSnapshot }: {
  room?: NonNullable<AppSnapshot["directVideo"]>;
  sessionGeneration: number;
  onSnapshot: (snapshot: AppSnapshot) => void;
}) {
  const scope = { sessionGeneration, mediaId: room?.mediaId ?? null };
  const { mediaId } = scope;
  const owner = useMemo(() => ({ sessionGeneration, mediaId }), [sessionGeneration, mediaId]);
  const snapshotRef = useRef(onSnapshot);
  useLayoutEffect(() => { snapshotRef.current = onSnapshot; }, [onSnapshot]);
  const [local, setLocal] = useState(() => emptyDirectCheckView(null));
  const [ui] = useState(() => createDirectCheckUi({
    apply: (next) => { snapshotRef.current(next); },
    publish: setLocal,
  }));
  useLayoutEffect(() => {
    ui.activate(owner);
    return () => { ui.deactivate(owner); };
  }, [owner, ui]);
  const checkId = room?.checking ? room.checkId : undefined;
  useLayoutEffect(() => { ui.observe(owner, checkId); }, [owner, checkId, ui]);
  const view = local.owner === owner ? local : emptyDirectCheckView(owner);
  const busy = view.checking || view.cancelling || room?.checking === true;
  const error = view.error;
  return <section className="rounded-xl border mp-border-rule mp-bg-wash px-4 py-3">
    <VideoLinkForm busy={busy} scope={scope} intent={room ? "directRoom" : "manualRoom"} action={room ? "checkDirect" : "openExternal"} label={room ? "Your video link" : "Public HTTPS page"}
      button={busy ? "Checking…" : room ? "Check link" : "Open in my browser"}
      onLink={(url) => {
        void ui.check(owner, () => supplyDirectVideo(url, !room, scope));
      }} />
    <p className="mp-text-muted text-xs mt-2">{room
      ? /^direct-v[34]:/.test(room.mediaId)
        ? "Own MP4/WebM: exact bytes. "+exactCost+" Retry faster link."
        : /^direct-v[567]:/.test(room.mediaId)
          ? "Own link, same clear VOD. Both Mac + mpv; sampled fragments/timing."
          : "Same-version own MP4/WebM. Sampled bytes/timeline, not full hash."
      : "Video plays outside Movie Party. Check access/edition/ads; sign in if needed. Manual sync; chat/calls here."}</p>
    <DirectCheckProgress progress={room?.progress} />
    {checkId && <button type="button" className="mp-text-muted text-xs underline" disabled={view.cancelling} onClick={() => {
      void ui.cancel(owner, checkId, () => cancelDirectCheck(checkId));
    }}>Cancel check</button>}
    {error && <p role="alert" className="mp-text-danger text-sm mt-2">{error}</p>}
  </section>;
}

import { compactHelpClass, panelDividerClass, secondaryFieldLabelClass, compactDisabledButtonClass, compactToolButtonClass } from "./classTokens";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { startPanelPoll } from "../../playback/panelPoll";

import {
  cancelPlaybackTranscode,
  getPlaybackAdvancedSnapshot,
  getPlaybackPictureInPictureState,
  grantPlaybackShare,
  notePlaybackAdvancedSource,
  revokePlaybackShare,
  runPlaybackMeasurement,
  setPlaybackPictureInPicture,
  setPlaybackQualityMode,
  setPlaybackQualityTier,
  setPlaybackSubtitleStyle,
  setPlaybackDeviceOptions,
  type DevicePlaybackOptions,
  type PlaybackAdvancedSnapshot,
  type PlaybackMeasurementReport,
  type SubtitleStyle,
} from "../../backend/appRuntime";
import {
  adaptiveAllowed,
  DEFAULT_DEVICE_OPTIONS,
  clampSubtitleStyle,
  loadPersonalization,
  savePersonalization,
  subtitleZoneFraction,
  tierLabel,
} from "../../playback/personalization";

/**
 * Settings › Playback: the M15 advanced modes.
 *
 * Every control states what it will do before it does it, and the panel shows
 * the Rust side's answer (including a refusal with its stable code) rather than
 * its own optimistic copy. Nothing here names a file or claims a fingerprint:
 * the runtime says which film is loaded, and sharing and re-encoding apply to
 * exactly that film (M20B).
 */
/** Matches `media::quality::MIN_LIVE_SAMPLES`; the runtime enforces the real one. */
const ADAPTIVE_SAMPLES_REQUIRED = 3;

function PlaybackSlider({label,value,min,max,step,change,testId}:{label:string;value:number;min:number;max:number;step:number;change:(value:number)=>void;testId?:string}) {
  return <label className={secondaryFieldLabelClass}>{label}<input type="range" min={min} max={max} step={step} value={value} className="mt-1 w-full" data-testid={testId} onChange={e=>{change(Number(e.target.value));}}/></label>;
}

export function PlaybackPersonalizationPanel() {
  const [snapshot,writeSnapshot]=useState<PlaybackAdvancedSnapshot|null>(null);
  const setSnapshot=useCallback((next:PlaybackAdvancedSnapshot)=>{
    // A missing IPC reply must reject before entering React’s state updater.
    const reply: unknown = next;
    if (!reply || typeof reply !== "object" || Array.isArray(reply)) throw Error("Could not read playback state.");
    writeSnapshot(prev=>(prev?.revision??0)>(next.revision??0)?prev:next);
  },[]);
  const scope=snapshot?.qualityScope;
  const [device, setDevice] = useState(() => loadPersonalization().deviceOptions ?? DEFAULT_DEVICE_OPTIONS);
  const tierEpoch = useRef(0);
  const [style, setStyle] = useState<SubtitleStyle>(() => loadPersonalization().subtitleStyle);
  const [measurement, setMeasurement] = useState<PlaybackMeasurementReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [refreshFailed, setRefreshFailed] = useState(false);

  useEffect(() => {
    let cancelled = false;
    notePlaybackAdvancedSource()
      .then((next) => {
        if (!cancelled) setSnapshot(next);
      })
      .catch((cause: unknown) => {
        if (!cancelled) setError(cause instanceof Error ? cause.message : String(cause));
      });
    return () => {
      cancelled = true;
    };
  }, [setSnapshot]);

  const activeRead = Boolean(snapshot?.source || snapshot?.transcode || snapshot?.pip.active);
  useEffect(() => {
    if (!activeRead) return;
    return startPanelPoll(getPlaybackAdvancedSnapshot, (next) => {
      setRefreshFailed(false);
      setSnapshot(next);
    }, () => { setRefreshFailed(true); });
  }, [activeRead,setSnapshot]);

  const runSnapshot = useCallback(async (job:()=>Promise<PlaybackAdvancedSnapshot>)=>{
    setBusy(true);
    try {setSnapshot(await job());setError(null);}
    catch(cause){setError(cause instanceof Error?cause.message:String(cause));}
    finally{setBusy(false);}
  },[setSnapshot]);
  const applyStyle = (next:SubtitleStyle)=>{
    const clamped=clampSubtitleStyle(next);
    setStyle(clamped);
    savePersonalization({...loadPersonalization(),subtitleStyle:clamped});
    return runSnapshot(()=>setPlaybackSubtitleStyle(clamped));
  };
  const chooseQuality = (mode:"original"|"adaptive")=> runSnapshot(async()=>{
    const result=await setPlaybackQualityMode(mode);
    if(!result.lastRefusal)savePersonalization({...loadPersonalization(),qualityMode:mode});
    return result;
  });

  const chooseTier = useCallback(async (tier: string) => {
    const epoch = ++tierEpoch.current;
    try {
      const result=await setPlaybackQualityTier(tier,scope);
      if (epoch===tierEpoch.current) {setSnapshot(result);setError(null);}
    } catch (cause) {
      if (epoch===tierEpoch.current) {
        setError(String(cause));
        await getPlaybackAdvancedSnapshot().then(next=>{if(epoch===tierEpoch.current)setSnapshot(next);}).catch(()=>undefined);
      }
    }
  }, [scope,setSnapshot]);

  const applyDevice = async (options: DevicePlaybackOptions) => {
    setDevice(options);
    savePersonalization({...loadPersonalization(),deviceOptions:options});
    try {setSnapshot(await setPlaybackDeviceOptions(options));}
    catch (cause) {setError(String(cause));}
  };

  const stopEncoding=()=>{++tierEpoch.current;return runSnapshot(()=>cancelPlaybackTranscode(scope,snapshot?.transcode?.requestId));};

  const togglePip = () => runSnapshot(async()=>{
    await setPlaybackPictureInPicture(!snapshot?.pip.active);
    return getPlaybackPictureInPictureState();
  });
  const share=()=>runSnapshot(()=>grantPlaybackShare(scope));
  const stopSharing=()=>runSnapshot(()=>revokePlaybackShare(scope));

  const measure = useCallback(async () => {
    setBusy(true);
    try {
      setMeasurement(await runPlaybackMeasurement());
      setError(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }, []);

  const adaptiveOpen = useMemo(
    () =>
      snapshot
        ? adaptiveAllowed(snapshot.modes) && snapshot.liveSamples >= ADAPTIVE_SAMPLES_REQUIRED
        : false,
    [snapshot],
  );
  const zone = subtitleZoneFraction(snapshot?.subtitles.active ?? false, style.fontScale);
  const refusal = snapshot?.lastRefusal ?? null;

  return (
    <div data-testid="settings-playback-advanced" className="min-h-[30rem] space-y-4">
      <section aria-labelledby="quality-heading">
        <h3 id="quality-heading" className="text-sm mp-text-fg">
          Local media quality
        </h3>
        <p className={compactHelpClass}>
          Preference ≠ decoded picture. Adaptive requires measured savings.
        </p>
        <div className="mt-3 flex flex-wrap gap-2">
          <button
            type="button"
            onClick={() => void chooseQuality("original")}
            aria-pressed={(snapshot?.qualityMode ?? "original") === "original"}
            disabled={busy}
            className="rounded-lg border mp-border-border px-3 py-1.5 text-xs mp-text-fg disabled:opacity-50"
            data-testid="quality-original"
          >
            Original quality (default)
          </button>
          <button
            type="button"
            onClick={() => void chooseQuality("adaptive")}
            aria-pressed={snapshot?.qualityMode === "adaptive"}
            disabled={busy || !adaptiveOpen}
            title={
              adaptiveOpen
                ? "Adaptive quality has measured evidence inside its budget"
                : "Needs a measurement inside the budget and real playback samples"
            }
            className={compactToolButtonClass}
            data-testid="quality-adaptive"
          >
            Adaptive{adaptiveOpen ? "" : " (off until measured)"}
          </button>
        </div>
        <p className="mt-2 text-[11px] mp-text-muted" data-testid="quality-samples">
          Real playback samples: {snapshot?.liveSamples ?? 0} of {ADAPTIVE_SAMPLES_REQUIRED}
          {snapshot?.liveSamples !== undefined && snapshot.liveSamples < ADAPTIVE_SAMPLES_REQUIRED
            ? " — adaptive is refused until enough arrive"
            : ""}
        </p>
        {snapshot?.transcode ? (
          <div className="mt-3 rounded-lg border mp-border-rule mp-bg-surface px-3 py-2" data-testid="transcode-progress">
            <p className="text-xs mp-text-secondary">
              Encoding {tierLabel(snapshot.transcode.tier)} ({snapshot.transcode.height}p):{" "}
              {snapshot.transcode.percent}%
            </p>
            <p className="mt-1 text-[11px] mp-text-muted">
              Current file stays until verified.
            </p>
            <button
              type="button"
              onClick={() => void stopEncoding()}
              className="mt-2 rounded-md border mp-border-border px-2 py-1 text-xs mp-text-fg"
              data-testid="transcode-cancel"
            >
              Stop encoding
            </button>
          </div>
        ) : null}
        {snapshot?.rendition ? (
          <p className="mt-3 text-xs mp-text-secondary" data-testid="rendition-active">
            Playing {tierLabel(snapshot.rendition.tier)} ({snapshot.rendition.height}p), encoded by{" "}
            {snapshot.rendition.encoder}.
          </p>
        ) : null}
        {snapshot?.source && <p className={compactHelpClass}>Decoded: {snapshot.source.height ?? "unmeasured"}{snapshot.source.height ? "p" : ""}{snapshot.isHost && !snapshot.encoderAvailable ? " · No encoder for this file/platform" : ""}</p>}
        {snapshot?.isHost && (snapshot.ladder.length > 0 || snapshot.rendition || snapshot.transcode) ? (
          <label className="mt-3 flex items-center gap-2 text-xs mp-text-secondary">
            Hold a tier
            <select
              aria-label="Hold a quality tier"
              value={snapshot.qualityTier}
              onChange={(event) => void chooseTier(event.target.value)}
              disabled={!scope || !snapshot.isHost || busy}
              className="rounded-md border mp-border-border mp-bg-surface px-2 py-1 text-xs mp-text-fg disabled:opacity-40"
              data-testid="quality-tier"
            >
              <option value="original">{tierLabel("original")}</option>
              {snapshot.ladder.map((tier) => (
                <option key={tier} value={tier} disabled={!snapshot.source?.shareable}>
                  {tierLabel(tier)}
                </option>
              ))}
            </select>
          </label>
        ) : null}
        {snapshot?.isHost && (snapshot.transcode || snapshot.rendition) && <button className={compactToolButtonClass} onClick={()=>void chooseTier("original")}>Original file</button>}
      </section>

      <section aria-labelledby="local-options" className={panelDividerClass}>
        <h3 id="local-options" className="text-sm mp-text-fg">On this device</h3>
        <p className={compactHelpClass}>Native only. Speed stays synchronized.</p>
        {([["volume","Volume",0,100,1],["subtitleDelayMs","Subtitle delay (ms)",-10000,10000,100]] as const).map(([key,label,min,max,step])=>(
          <PlaybackSlider key={key} label={`${label} ${String(device[key])}`} value={device[key]} min={min} max={max} step={step} change={value=>void applyDevice({...device,[key]:value})}/>
        ))}
        <label className={secondaryFieldLabelClass}><input type="checkbox" checked={device.muted} onChange={e=>void applyDevice({...device,muted:e.target.checked})}/> Mute movie</label>
        <label className={secondaryFieldLabelClass}>Aspect <select className={compactToolButtonClass} value={device.aspect} onChange={e=>void applyDevice({...device,aspect:e.target.value as DevicePlaybackOptions["aspect"]})}><option value="auto">Original</option><option value="wide">16:9</option><option value="classic">4:3</option></select></label>
        <p className={compactHelpClass}>{snapshot?.deviceEffective?.length ? "Player: "+snapshot.deviceEffective.map(([name,value])=>name+"="+value).join(", ") : "Awaiting player"}</p>
      </section>

      <section aria-labelledby="subtitles-heading" className={panelDividerClass}>
        <h3 id="subtitles-heading" className="text-sm mp-text-fg">
          Subtitle presentation
        </h3>
        <p className={compactHelpClass}>
          Applies to the native player. Authored ASS subtitles keep their own colour, outline and
          weight; plain subtitles take the full style.
        </p>
        {snapshot && snapshot.effectiveSubtitle.length > 0 ? (
          <p className="mt-1 text-[11px] mp-text-muted" data-testid="subtitle-readback">
            Player:{" "}
            {snapshot.effectiveSubtitle
              .map(([name, value]) => `${name}=${value || "not applied"}`)
              .join(", ")}
          </p>
        ) : null}
        <div className="mt-3 space-y-3">
          {([["fontScale","Size "+style.fontScale.toFixed(2)+"×",0.6,2,0.05,"subtitle-scale"],
             ["positionPercent",`Distance from top ${String(Math.round(style.positionPercent))}%`,60,100,1,"subtitle-position"],
             ["backgroundOpacity",`Backing box ${String(Math.round(style.backgroundOpacity*100))}%`,0,0.9,0.05,"subtitle-background"]] as const).map(([key,label,min,max,step,testId])=>
            <PlaybackSlider key={key} label={label} value={style[key]} min={min} max={max} step={step} testId={testId} change={value=>void applyStyle({...style,[key]:value})}/>)}
          <label className="flex items-center gap-2 text-xs mp-text-secondary">
            <input
              type="checkbox"
              checked={style.bold}
              onChange={(event) => void applyStyle({ ...style, bold: event.target.checked })}
              data-testid="subtitle-bold"
            />
            Bold text
          </label>
          <p className="text-xs mp-text-muted" data-testid="subtitle-zone">
            Chat clears the bottom {Math.round(zone * 100)}% of the picture
            {snapshot?.subtitles.active ? "" : " (no subtitle track showing)"}.
          </p>
        </div>
      </section>

      <section aria-labelledby="pip-heading" className={panelDividerClass}>
        <h3 id="pip-heading" className="text-sm mp-text-fg">
          Picture-in-picture
        </h3>
        <p className={compactHelpClass}>
          On Mac, this floats the movie only. Your call and privacy controls stay
          in the main window. Close the floating window to return to the room.
          For YouTube, use Movie Party fullscreen instead.
        </p>
        <button
          type="button"
          onClick={() => void togglePip()}
          disabled={busy}
          aria-pressed={snapshot?.pip.active ?? false}
          className={compactDisabledButtonClass}
          data-testid="pip-toggle"
        >
          {snapshot?.pip.active ? "Leave picture-in-picture" : "Enter picture-in-picture"}
        </button>
      </section>

      <section aria-labelledby="sharing-heading" className={panelDividerClass}>
        <h3 id="sharing-heading" className="text-sm mp-text-fg">
          Share a local film
        </h3>
        <p className={compactHelpClass}>
          Consent is room/source-specific. Revoke cancels pending encodes; the base file stays.
        </p>
        {snapshot?.sharing.sharing ? (
          <div className="mt-3 rounded-lg border mp-border-warning mp-bg-warning-wash px-3 py-2">
            <p className="text-xs mp-text-warning" data-testid="sharing-indicator">
              Rendition: {snapshot.sharing.active?.displayName ?? "this film"}
            </p>
            <button
              type="button"
              onClick={() => void stopSharing()}
              disabled={busy}
              className="mt-2 rounded-md border mp-border-warning px-2 py-1 text-xs mp-text-warning disabled:opacity-50"
              data-testid="sharing-stop"
            >
              Revoke rendition consent
            </button>
          </div>
        ) : (
          <div className="mt-3 space-y-2">
            <p className="text-xs mp-text-secondary" data-testid="sharing-source">
              {snapshot?.source
                ? `Loaded: ${snapshot.source.displayName}`
                : "No film is loaded yet."}
            </p>
            <button
              type="button"
              onClick={() => void share()}
              disabled={busy || !scope || !snapshot.isHost || !snapshot.source || snapshot.source.providerBacked}
              className={compactToolButtonClass}
              data-testid="sharing-start"
            >
              Allow a local rendition
            </button>
          </div>
        )}
      </section>

      <section aria-labelledby="measurement-heading" className={panelDividerClass}>
        <h3 id="measurement-heading" className="text-sm mp-text-fg">
          Measurement
        </h3>
        <p className={compactHelpClass}>
          A mode is only enabled by default once measured evidence fits its budget. Encode and
          stream cost need a real player and encoder, so those modes stay opt-in.
        </p>
        <button
          type="button"
          onClick={() => void measure()}
          disabled={busy}
          className={compactDisabledButtonClass}
          data-testid="run-measurement"
        >
          Run measurement
        </button>
        {measurement ? (
          <ul className="mt-3 space-y-1 text-xs mp-text-secondary" data-testid="measurement-results">
            <li>Quality decision p95 {measurement.quality.p95Us} µs</li>
            <li>Subtitle mapping p95 {measurement.subtitles.p95Us} µs</li>
            <li>Picture-in-picture check p95 {measurement.pictureInPicture.p95Us} µs</li>
            <li>
              Inside budget: {measurement.withinBudget.length > 0 ? measurement.withinBudget.join(", ") : "none yet"}
            </li>
          </ul>
        ) : null}
      </section>

      {refusal ? (
        <p className="text-xs mp-text-warning" role="status" data-testid="playback-refusal">
          {refusal.reason} ({refusal.code})
        </p>
      ) : null}
      {refreshFailed && <p className="text-xs mp-text-muted" role="status">Readout unavailable; trying again.</p>}
      {error ? (
        <p className="text-xs mp-text-danger" role="alert">
          {error}
        </p>
      ) : null}
      {!snapshot && !error ? <p className="text-xs mp-text-muted">Reading playback state…</p> : null}
      {snapshot && snapshot.subtitles.active && snapshot.subtitles.language ? (
        <p className="text-xs mp-text-muted">
          Showing {snapshot.subtitles.language} subtitles
        </p>
      ) : null}
    </div>
  );
}

export default PlaybackPersonalizationPanel;

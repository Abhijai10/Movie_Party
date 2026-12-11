import { useCallback, useEffect, useMemo, useState } from "react";

import {
  getPlaybackAdvancedSnapshot,
  grantPlaybackShare,
  revokePlaybackShare,
  runPlaybackMeasurement,
  setPlaybackPictureInPicture,
  setPlaybackQualityMode,
  setPlaybackQualityTier,
  setPlaybackSubtitleStyle,
  type PlaybackAdapter,
  type PlaybackAdvancedSnapshot,
  type PlaybackMeasurementReport,
  type SubtitleStyle,
} from "../../backend/appRuntime";
import {
  adaptiveAllowed,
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
 * its own optimistic copy. Original quality is the default and stays the
 * default; adaptive quality is offered only once the measurement gate opened.
 */
export function PlaybackPersonalizationPanel({
  adapter,
  playing,
}: {
  adapter: PlaybackAdapter;
  playing: boolean;
}) {
  const [snapshot, setSnapshot] = useState<PlaybackAdvancedSnapshot | null>(null);
  const [style, setStyle] = useState<SubtitleStyle>(() => loadPersonalization().subtitleStyle);
  const [measurement, setMeasurement] = useState<PlaybackMeasurementReport | null>(null);
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState<string | null>(null);
  const [shareName, setShareName] = useState("");
  const [shareProtection, setShareProtection] = useState<"unprotected" | "protected">("unprotected");

  useEffect(() => {
    let cancelled = false;
    getPlaybackAdvancedSnapshot()
      .then((next) => {
        if (!cancelled) setSnapshot(next);
      })
      .catch((cause: unknown) => {
        if (!cancelled) setError(cause instanceof Error ? cause.message : String(cause));
      });
    return () => {
      cancelled = true;
    };
  }, []);

  const applyStyle = useCallback(
    async (next: SubtitleStyle) => {
      const clamped = clampSubtitleStyle(next);
      setStyle(clamped);
      savePersonalization({ qualityMode: loadPersonalization().qualityMode, subtitleStyle: clamped });
      setBusy(true);
      try {
        const result = await setPlaybackSubtitleStyle(clamped, adapter);
        setSnapshot(result);
        setError(null);
      } catch (cause) {
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        setBusy(false);
      }
    },
    [adapter],
  );

  const chooseQuality = useCallback(
    async (mode: "original" | "adaptive") => {
      setBusy(true);
      try {
        const result = await setPlaybackQualityMode(mode);
        setSnapshot(result);
        if (!result.lastRefusal) {
          savePersonalization({
            qualityMode: mode,
            subtitleStyle: loadPersonalization().subtitleStyle,
          });
        }
        setError(null);
      } catch (cause) {
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        setBusy(false);
      }
    },
    [],
  );

  const chooseTier = useCallback(
    async (tier: string) => {
      setBusy(true);
      try {
        setSnapshot(await setPlaybackQualityTier(tier, adapter));
        setError(null);
      } catch (cause) {
        setError(cause instanceof Error ? cause.message : String(cause));
      } finally {
        setBusy(false);
      }
    },
    [adapter],
  );

  const togglePip = useCallback(async () => {
    const enabled = !(snapshot?.pip.active ?? false);
    setBusy(true);
    try {
      setSnapshot(await setPlaybackPictureInPicture(enabled, adapter, playing));
      setError(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }, [adapter, playing, snapshot]);

  const share = useCallback(async () => {
    const name = shareName.trim();
    if (!name) return;
    setBusy(true);
    try {
      setSnapshot(
        await grantPlaybackShare({
          fingerprint: `local:${name.toLowerCase()}`,
          displayName: name,
          origin: "localFile",
          protection: shareProtection,
        }),
      );
      setError(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }, [shareName, shareProtection]);

  const stopSharing = useCallback(async () => {
    setBusy(true);
    try {
      setSnapshot(await revokePlaybackShare());
      setError(null);
    } catch (cause) {
      setError(cause instanceof Error ? cause.message : String(cause));
    } finally {
      setBusy(false);
    }
  }, []);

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
    () => (snapshot ? adaptiveAllowed(snapshot.modes) : false),
    [snapshot],
  );
  const zone = subtitleZoneFraction(snapshot?.subtitles.active ?? false, style.fontScale);
  const refusal = snapshot?.lastRefusal ?? null;

  return (
    <div data-testid="settings-playback-advanced" className="min-h-[30rem] space-y-4">
      <section aria-labelledby="quality-heading">
        <h3 id="quality-heading" className="text-sm text-white/85">
          Local media quality
        </h3>
        <p className="mt-1 text-xs text-white/50">
          Original quality plays the file exactly as it is. Adaptive only drops a step while
          measurements show a sustained shortfall, and never above the source.
        </p>
        <div className="mt-3 flex flex-wrap gap-2">
          <button
            type="button"
            onClick={() => void chooseQuality("original")}
            aria-pressed={(snapshot?.qualityMode ?? "original") === "original"}
            disabled={busy}
            className="rounded-lg border border-white/15 px-3 py-1.5 text-xs text-white/85 disabled:opacity-50"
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
                : "Off until a measurement on this machine fits the budget"
            }
            className="rounded-lg border border-white/15 px-3 py-1.5 text-xs text-white/85 disabled:opacity-40"
            data-testid="quality-adaptive"
          >
            Adaptive{adaptiveOpen ? "" : " (off until measured)"}
          </button>
        </div>
        {snapshot && snapshot.ladder.length > 0 ? (
          <label className="mt-3 flex items-center gap-2 text-xs text-white/60">
            Hold a tier
            <select
              aria-label="Hold a quality tier"
              value={snapshot.qualityTier}
              onChange={(event) => void chooseTier(event.target.value)}
              className="rounded-md border border-white/15 bg-black/40 px-2 py-1 text-xs text-white/85"
              data-testid="quality-tier"
            >
              <option value="original">{tierLabel("original")}</option>
              {snapshot.ladder.map((tier) => (
                <option key={tier} value={tier}>
                  {tierLabel(tier)}
                </option>
              ))}
            </select>
          </label>
        ) : null}
      </section>

      <section aria-labelledby="subtitles-heading" className="border-t border-white/[0.06] pt-4">
        <h3 id="subtitles-heading" className="text-sm text-white/85">
          Subtitle presentation
        </h3>
        <p className="mt-1 text-xs text-white/50">
          Applies to the native player. Authored ASS subtitles keep their own colour, outline and
          weight; plain subtitles take the full style.
        </p>
        <div className="mt-3 space-y-3">
          <label className="block text-xs text-white/60">
            Size {style.fontScale.toFixed(2)}×
            <input
              type="range"
              min={0.6}
              max={2}
              step={0.05}
              value={style.fontScale}
              onChange={(event) =>
                void applyStyle({ ...style, fontScale: Number(event.target.value) })
              }
              className="mt-1 w-full"
              data-testid="subtitle-scale"
            />
          </label>
          <label className="block text-xs text-white/60">
            Distance from top {Math.round(style.positionPercent)}%
            <input
              type="range"
              min={60}
              max={100}
              step={1}
              value={style.positionPercent}
              onChange={(event) =>
                void applyStyle({ ...style, positionPercent: Number(event.target.value) })
              }
              className="mt-1 w-full"
              data-testid="subtitle-position"
            />
          </label>
          <label className="block text-xs text-white/60">
            Backing box {Math.round(style.backgroundOpacity * 100)}%
            <input
              type="range"
              min={0}
              max={0.9}
              step={0.05}
              value={style.backgroundOpacity}
              onChange={(event) =>
                void applyStyle({ ...style, backgroundOpacity: Number(event.target.value) })
              }
              className="mt-1 w-full"
              data-testid="subtitle-background"
            />
          </label>
          <label className="flex items-center gap-2 text-xs text-white/60">
            <input
              type="checkbox"
              checked={style.bold}
              onChange={(event) => void applyStyle({ ...style, bold: event.target.checked })}
              data-testid="subtitle-bold"
            />
            Bold text
          </label>
          <p className="text-xs text-white/40" data-testid="subtitle-zone">
            Chat clears the bottom {Math.round(zone * 100)}% of the picture
            {snapshot?.subtitles.active ? "" : " (no subtitle track showing)"}.
          </p>
        </div>
      </section>

      <section aria-labelledby="pip-heading" className="border-t border-white/[0.06] pt-4">
        <h3 id="pip-heading" className="text-sm text-white/85">
          Picture-in-picture
        </h3>
        <p className="mt-1 text-xs text-white/50">
          The native surface floats its own window; a web player uses the page&apos;s own
          picture-in-picture. The YouTube iframe and a companion&apos;s browser window are not ours
          to move.
        </p>
        <button
          type="button"
          onClick={() => void togglePip()}
          disabled={busy}
          aria-pressed={snapshot?.pip.active ?? false}
          className="mt-3 rounded-lg border border-white/15 px-3 py-1.5 text-xs text-white/85 disabled:opacity-50"
          data-testid="pip-toggle"
        >
          {snapshot?.pip.active ? "Leave picture-in-picture" : "Enter picture-in-picture"}
        </button>
      </section>

      <section aria-labelledby="sharing-heading" className="border-t border-white/[0.06] pt-4">
        <h3 id="sharing-heading" className="text-sm text-white/85">
          Share a local film
        </h3>
        <p className="mt-1 text-xs text-white/50">
          Only a file on this computer that is not protected can be shared, and only while you keep
          it on. Stopping is immediate.
        </p>
        {snapshot?.sharing.sharing ? (
          <div className="mt-3 rounded-lg border border-amber-300/30 bg-amber-300/10 px-3 py-2">
            <p className="text-xs text-amber-100/90" data-testid="sharing-indicator">
              Sharing {snapshot.sharing.active?.displayName ?? "a film"} with the room
            </p>
            <button
              type="button"
              onClick={() => void stopSharing()}
              disabled={busy}
              className="mt-2 rounded-md border border-amber-200/40 px-2 py-1 text-xs text-amber-50 disabled:opacity-50"
              data-testid="sharing-stop"
            >
              Stop sharing
            </button>
          </div>
        ) : (
          <div className="mt-3 space-y-2">
            <input
              type="text"
              value={shareName}
              onChange={(event) => {
                setShareName(event.target.value);
              }}
              placeholder="Film name as it appears on this computer"
              aria-label="Film to share"
              className="w-full rounded-md border border-white/15 bg-black/40 px-2 py-1.5 text-xs text-white/85"
              data-testid="sharing-name"
            />
            <label className="flex items-center gap-2 text-xs text-white/60">
              <input
                type="checkbox"
                checked={shareProtection === "protected"}
                onChange={(event) => {
                  setShareProtection(event.target.checked ? "protected" : "unprotected");
                }}
                data-testid="sharing-protected"
              />
              This file is DRM-protected (it will be refused)
            </label>
            <button
              type="button"
              onClick={() => void share()}
              disabled={busy || shareName.trim().length === 0}
              className="rounded-lg border border-white/15 px-3 py-1.5 text-xs text-white/85 disabled:opacity-40"
              data-testid="sharing-start"
            >
              Share with the room
            </button>
          </div>
        )}
      </section>

      <section aria-labelledby="measurement-heading" className="border-t border-white/[0.06] pt-4">
        <h3 id="measurement-heading" className="text-sm text-white/85">
          Measurement
        </h3>
        <p className="mt-1 text-xs text-white/50">
          A mode is only enabled by default once measured evidence fits its budget. Encode and
          stream cost need a real player and encoder, so those modes stay opt-in.
        </p>
        <button
          type="button"
          onClick={() => void measure()}
          disabled={busy}
          className="mt-3 rounded-lg border border-white/15 px-3 py-1.5 text-xs text-white/85 disabled:opacity-50"
          data-testid="run-measurement"
        >
          Run measurement
        </button>
        {measurement ? (
          <ul className="mt-3 space-y-1 text-xs text-white/60" data-testid="measurement-results">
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
        <p className="text-xs text-amber-200/90" role="status" data-testid="playback-refusal">
          {refusal.reason} ({refusal.code})
        </p>
      ) : null}
      {error ? (
        <p className="text-xs text-rose-200/90" role="alert">
          {error}
        </p>
      ) : null}
      {!snapshot && !error ? <p className="text-xs text-white/40">Reading playback state…</p> : null}
      {snapshot && snapshot.subtitles.active && snapshot.subtitles.language ? (
        <p className="text-xs text-white/40">
          Showing {snapshot.subtitles.language} subtitles
        </p>
      ) : null}
    </div>
  );
}

export default PlaybackPersonalizationPanel;

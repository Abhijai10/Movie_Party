// Test-only IPC fixture. Never imported by the production entry point.
//
// The Playback settings panel is embedded in SettingsView, which needs a whole
// Tauri app (snapshot, provider session, tailnet) to render. This fixture mounts
// the panel alone and answers its nine commands, so the browser check can drive
// the real controls at phone and desktop widths.

import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC } from "@tauri-apps/api/mocks";

import type { PlaybackAdvancedSnapshot } from "../backend/appRuntime";
import { PlaybackPersonalizationPanel } from "../components/mp/PlaybackPersonalizationPanel";
import "../styles.css";

const params=new URLSearchParams(location.search);
const BASE: PlaybackAdvancedSnapshot = {
  revision:1,qualityScope: params.has("guest")?null:"fixture-scope",
  encoderAvailable:!params.has("noencoder"),
  deviceOptions:{volume:100,muted:false,subtitleDelayMs:0,aspect:"auto"},
  deviceEffective:[],
  qualityMode: "original",
  qualityTier: "original",
  sourceHeight: 1080,
  ladder: params.has("noencoder") ? [] : ["720p", "480p"],
  subtitles: {
    active: true,
    format: "plain",
    language: "en",
    style: { fontScale: 1, positionPercent: 100, backgroundOpacity: 0.45, outline: 2.5, bold: false },
  },
  pip: { active: false, adapter: null, reportsPosition: true, closesOnRouteChange: true },
  sharing: { sharing: false, active: null, history: [] },
  effectiveSubtitle: [],
  rendition: null,
  transcode: null,
  source: { displayName: "Movie Party test film.mp4", height: 1080, providerBacked: false, shareable: false },
  liveSamples: 0,
  playing: false,
  isHost: !params.has("guest"),
  transferActive: false,
  modes: [
    { mode: "adaptiveQuality", enabledByDefault: false, evidence: null },
    { mode: "authorizedTranscode", enabledByDefault: false, evidence: null },
    { mode: "pictureInPicture", enabledByDefault: false, evidence: null },
    { mode: "unprotectedSharing", enabledByDefault: false, evidence: null },
  ],
  budgets: [
    { mode: "adaptiveQuality", maxLatencyP95Ms: 2, maxCpuDeltaPercent: 3, maxDriftMs: 10, minSamples: 3 },
    { mode: "authorizedTranscode", maxLatencyP95Ms: 250, maxCpuDeltaPercent: 25, maxDriftMs: 10, minSamples: 3 },
    { mode: "pictureInPicture", maxLatencyP95Ms: 16, maxCpuDeltaPercent: 4, maxDriftMs: 10, minSamples: 3 },
    { mode: "unprotectedSharing", maxLatencyP95Ms: 100, maxCpuDeltaPercent: 15, maxDriftMs: 20, minSamples: 3 },
  ],
  lastRefusal: null,
};

let view: PlaybackAdvancedSnapshot = BASE;
let pending=0;
const next=(change:Partial<PlaybackAdvancedSnapshot>)=>view={...view,...change,revision:(view.revision??0)+1};

mockIPC((cmd, payload) => {
  const args = (payload ?? {}) as Record<string, unknown>;
  switch (cmd) {
    case "playback_advanced_snapshot":
    case "note_playback_advanced_source":
      return view;
    case "sample_playback_quality":
      view = { ...view, liveSamples: view.liveSamples + 1 };
      return view;
    case "set_playback_quality_mode": {
      const mode = args.mode === "adaptive" ? "adaptive" : "original";
      if (mode === "adaptive") {
        view = {
          ...view,
          qualityMode: "original",
          lastRefusal: {
            code: "MP-QUALITY-001",
            reason:
              "adaptive quality has no measured evidence inside its budget, so original quality stays",
          },
        };
        return view;
      }
      view = { ...view, qualityMode: "original", lastRefusal: null };
      return view;
    }
    case "set_playback_quality_tier": {
      if(args.scope!==view.qualityScope||!view.isHost)throw Error("stale scope");
      const tier=String(args.tier);
      const id=++pending;
      if(tier==="original")return next({qualityTier:tier,rendition:null,transcode:null,lastRefusal:null});
      if(!view.source?.shareable)throw Error("grant required");
      next({transcode:{requestId:String(id),tier,height:480,percent:20}});
      return new Promise((resolve,reject)=>setTimeout(()=>{
        if(id!==pending){reject(Error("superseded fixture request"));return;}
        resolve(next({qualityTier:tier,transcode:null,rendition:{tier,mediaId:"fixture-rendition",height:480,durationMs:6000,encoder:"fixture"}}));
      },3500));
    }
    case "cancel_playback_transcode":
      if(args.scope!==view.qualityScope||args.requestId!==view.transcode?.requestId)throw Error("stale request");
      ++pending;return next({transcode:null});
    case "set_playback_device_options": {
      const options=args.options as NonNullable<PlaybackAdvancedSnapshot["deviceOptions"]>;
      return next({deviceOptions:options,deviceEffective:[["volume",String(options.volume)],["mute",options.muted?"yes":"no"],["sub-delay",String(options.subtitleDelayMs/1000)],["video-aspect-override",options.aspect]]});
    }
    case "set_playback_subtitle_style": {
      const style = args.style as PlaybackAdvancedSnapshot["subtitles"]["style"];
      view = {
        ...view,
        subtitles: { ...view.subtitles, style },
        effectiveSubtitle: [
          ["sub-scale", style.fontScale.toFixed(2)],
          ["sub-pos", String(style.positionPercent)],
        ],
        lastRefusal: null,
      };
      return view;
    }
    case "set_playback_picture_in_picture": {
      const enabled = args.enabled === true;
      view = {
        ...view,
        pip: { ...view.pip, active: enabled, adapter: enabled ? "nativeLibmpv" : null },
      };
      return view;
    }
    case "playback_picture_in_picture_state":
      return view;
    case "grant_playback_share": {
      const active = {
        fingerprint: "blake3-test-film",
        displayName: view.source?.displayName ?? "This film",
        grantedAtMs: 1_700_000_000_000,
        roomId: "room-1",
        sessionGeneration: 3,
        revoked: false,
      };
      if(args.scope!==view.qualityScope||!view.source)throw Error("stale scope");
      return next({source:{...view.source,shareable:true},qualityScope:"fixture-granted",sharing:{sharing:true,active,history:[active]}});
    }
    case "revoke_playback_share":
      if(args.scope!==view.qualityScope||!view.source)throw Error("stale scope");
      ++pending;return next({transcode:null,source:{...view.source,shareable:false},qualityScope:"fixture-revoked",sharing:{...view.sharing,sharing:false,active:null}});
    case "run_playback_measurement":
      return {
        quality: { samples: 2000, p95Us: 1, maxUs: 9 },
        subtitles: { samples: 2000, p95Us: 2, maxUs: 11 },
        pictureInPicture: { samples: 2000, p95Us: 0, maxUs: 3 },
        withinBudget: ["adaptiveQuality", "pictureInPicture"],
      };
    default:
      throw new Error(`MP-TEST-001: unexpected command ${cmd}`);
  }
});

const rootElement = document.getElementById("root");
if (!rootElement) throw new Error("MP-TEST-002: missing #root element");

createRoot(rootElement).render(
  <MotionProvider>
    <main className="min-h-screen bg-[#07080c] p-6 text-white">
      <h1 className="mb-4 text-lg text-white/90">Settings › Playback</h1>
      <div className="mx-auto max-w-2xl">
        <PlaybackPersonalizationPanel />
      </div>
    </main>
  </MotionProvider>,
);

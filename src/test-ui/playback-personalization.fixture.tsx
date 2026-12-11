// Test-only IPC fixture. Never imported by the production entry point.
//
// The Playback settings panel is embedded in SettingsView, which needs a whole
// Tauri app (snapshot, provider session, tailnet) to render. This fixture mounts
// the panel alone and answers its nine commands, so the browser check can drive
// the real controls at phone and desktop widths.

import { createRoot } from "react-dom/client";
import { mockIPC } from "@tauri-apps/api/mocks";

import type { PlaybackAdvancedSnapshot } from "../backend/appRuntime";
import { PlaybackPersonalizationPanel } from "../components/mp/PlaybackPersonalizationPanel";
import "../styles.css";

const BASE: PlaybackAdvancedSnapshot = {
  qualityMode: "original",
  qualityTier: "original",
  sourceHeight: 1080,
  ladder: ["720p", "480p", "360p"],
  subtitles: {
    active: true,
    format: "plain",
    language: "en",
    style: { fontScale: 1, positionPercent: 100, backgroundOpacity: 0.45, outline: 2.5, bold: false },
  },
  pip: { active: false, adapter: null, reportsPosition: true, closesOnRouteChange: true },
  sharing: { sharing: false, active: null, history: [] },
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

mockIPC((cmd, payload) => {
  const args = (payload ?? {}) as Record<string, unknown>;
  switch (cmd) {
    case "playback_advanced_snapshot":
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
      const tier = typeof args.tier === "string" ? args.tier : "original";
      view = { ...view, qualityTier: tier, lastRefusal: null };
      return view;
    }
    case "set_playback_subtitle_style": {
      const style = args.style as PlaybackAdvancedSnapshot["subtitles"]["style"];
      if (args.adapter !== "nativeLibmpv") {
        view = {
          ...view,
          lastRefusal: {
            code: "MP-SUB-001",
            reason: "this adapter does not expose subtitle styling to the host",
          },
        };
        return view;
      }
      view = { ...view, subtitles: { ...view.subtitles, style }, lastRefusal: null };
      return view;
    }
    case "set_playback_picture_in_picture": {
      const enabled = args.enabled === true;
      if (enabled && args.adapter !== "nativeLibmpv" && args.adapter !== "genericWeb") {
        view = {
          ...view,
          lastRefusal: {
            code: "MP-PIP-001",
            reason: "this adapter cannot be moved into picture-in-picture",
          },
        };
        return view;
      }
      view = { ...view, pip: { ...view.pip, active: enabled, adapter: enabled ? String(args.adapter) : null } };
      return view;
    }
    case "grant_playback_share": {
      const candidate = args.candidate as { displayName: string; protection: string };
      if (candidate.protection !== "unprotected") {
        throw new Error("This media is protected, so it cannot be shared with the room.");
      }
      const grant = {
        fingerprint: `local:${candidate.displayName.toLowerCase()}`,
        displayName: candidate.displayName,
        grantedAtMs: 1_700_000_000_000,
      };
      view = { ...view, sharing: { sharing: true, active: grant, history: [grant] } };
      return view;
    }
    case "revoke_playback_share":
      view = { ...view, sharing: { ...view.sharing, sharing: false, active: null } };
      return view;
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
  <main className="min-h-screen bg-[#07080c] p-6 text-white">
    <h1 className="mb-4 text-lg text-white/90">Settings › Playback</h1>
    <div className="mx-auto max-w-2xl">
      <PlaybackPersonalizationPanel adapter="nativeLibmpv" playing />
    </div>
  </main>,
);

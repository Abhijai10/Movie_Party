// Test-only IPC fixture. Never imported by the production entry point.
//
// The track menu only appears inside a running room with a loaded movie, which
// needs a second device and a real file. This harness renders the real
// TrackMenu against fixed answers so its ready, empty, error and loading states
// can be looked at at phone and desktop widths. It declares the viewport meta so
// a 390px render really is the phone layout.
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC as installIpcHarness, mockWindows as installWindowHarness } from "@tauri-apps/api/mocks";

import type { PlaybackTracks } from "../backend/appRuntime";
import { TrackMenu } from "../components/mp/TrackMenu";
import "../styles.css";

installWindowHarness("main");

const READY: PlaybackTracks = {
  audio: [
    { id: 2, kind: "audio", language: "eng", title: null, codec: "aac" },
    { id: 5, kind: "audio", language: "fra", title: null, codec: "ac3" },
  ],
  subtitles: [
    { id: 3, kind: "subtitle", language: "eng", title: null, codec: "subrip" },
    { id: 7, kind: "subtitle", language: "spa", title: null, codec: "ass" },
  ],
  selectedAudio: 2,
  selectedSubtitle: 3,
};

const EMPTY: PlaybackTracks = {
  audio: [],
  subtitles: [],
  selectedAudio: null,
  selectedSubtitle: null,
};

type Mode = "ready" | "empty" | "error" | "loading";

const state: { mode: Mode; tracks: PlaybackTracks } = { mode: "ready", tracks: READY };

installIpcHarness((cmd, payload) => {
  if (cmd === "playback_tracks") {
    if (state.mode === "error") {
      return Promise.reject(new Error("MP-MEDIA-001 libmpv is unavailable in this environment"));
    }
    if (state.mode === "loading") {
      return new Promise((resolve) => {
        setTimeout(() => {
          resolve(READY);
        }, 2500);
      });
    }
    if (state.mode === "empty") {
      return Promise.resolve(EMPTY);
    }
    return Promise.resolve(state.tracks);
  }
  if (cmd === "select_playback_track") {
    const args = payload as { kind: "audio" | "subtitle"; id: number | null };
    state.tracks = {
      ...state.tracks,
      selectedAudio: args.kind === "audio" ? args.id : state.tracks.selectedAudio,
      selectedSubtitle: args.kind === "subtitle" ? args.id : state.tracks.selectedSubtitle,
    };
    return Promise.resolve(state.tracks);
  }
  return Promise.reject(new Error(`fixture does not stub ${cmd}`));
});

function Harness() {
  const [mode, setMode] = useState<Mode>("ready");

  return (
    <div style={{ minHeight: "100vh", padding: 24, background: "#07060c", color: "#f2f2f5" }}>
      <div style={{ display: "flex", flexWrap: "wrap", gap: 8 }} role="group" aria-label="Fixture state">
        {(["ready", "empty", "error", "loading"] as Mode[]).map((candidate) => (
          <button
            key={candidate}
            type="button"
            onClick={() => {
              state.mode = candidate;
              state.tracks = candidate === "empty" ? EMPTY : { ...READY };
              setMode(candidate);
            }}
            style={{
              height: 44,
              padding: "0 16px",
              borderRadius: 8,
              border: "1px solid rgba(255,255,255,0.16)",
              fontSize: 12,
              background: mode === candidate ? "rgba(255,255,255,0.18)" : "rgba(255,255,255,0.06)",
              color: "#fff",
            }}
          >
            {candidate}
          </button>
        ))}
      </div>
      <div
        style={{
          position: "relative",
          marginTop: 24,
          height: 760,
          borderRadius: 16,
          overflow: "hidden",
          background: "#05050c",
          border: "1px solid #231f33",
        }}
      >
        <p style={{ position: "absolute", left: 24, top: 24, fontSize: 12, color: "#a19dac" }}>
          Stubbed room surface
        </p>
        <TrackMenu key={mode} visible onTracksChange={() => undefined} />
      </div>
    </div>
  );
}

const root = createRoot(document.getElementById("root") as HTMLElement);
root.render(<MotionProvider><Harness /></MotionProvider>);

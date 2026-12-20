// Test-only IPC fixture for the companion settings section. Never imported by
// the production entry point.
//
// The real section talks to the Tauri backend, so it cannot render in a plain
// browser. This harness answers the same commands with a paired Safari status,
// which is the state the M7A work added, so the browser line and the Safari
// guidance can be looked at at phone and desktop widths.
import { useState } from "react";
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC } from "@tauri-apps/api/mocks";
import { DEFAULT_BROWSER, type BrowserPreferences } from "../backend/browserPreferences";
import { CompanionSettings } from "../views/CompanionSettings";
import type { CompanionStatus } from "../backend/appRuntime";
import "../styles.css";

const paired: CompanionStatus = {
  listening: true,
  port: 47990,
  pairingCode: "K7QM-3XPD",
  paired: true,
  browser: "Safari",
  protocol: 2,
  granted: ["identify_tab", "report_content", "report_playback"],
  refused: [
    { capability: "request_navigation", reason: "This provider does not allow it." },
    { capability: "control_playback", reason: "This provider does not allow it." },
  ],
  error: null,
  guidance: null,
};

const phase = new URLSearchParams(window.location.search).get("phase");
let historicalChecks = 0;
let released = false;
let releaseStatus: ((status: CompanionStatus) => void) | undefined;
const waiting: CompanionStatus = { ...paired, paired: false, browser: null, connectionState: "waiting" };
const connected: CompanionStatus = { ...paired, connectionState: "connected" };
mockIPC((command) => {
  if (command === "companion_status") {
    if (phase === "unavailable") throw new Error("Synthetic status IPC unavailable");
    if (phase === "disconnected") return { ...paired, connectionState: "disconnected" };
    if (phase === "connected") return connected;
    if (phase === "stale") {
      if (released) return waiting;
      if (++historicalChecks === 1) return connected;
      document.body.dataset.statusReadStarted = "true";
      return new Promise<CompanionStatus>((resolve) => { releaseStatus = resolve; });
    }
    return paired;
  }
  if (command === "companion_new_code") return paired;
  if (command === "companion_start") return paired;
  if (command === "companion_stop") return { ...paired, listening: false };
  if (command === "companion_unlink") return waiting;
  if (command === "companion_install_chosen_host") {
    return "/Users/someone/Library/Application Support/Google/Chrome/NativeMessagingHosts/desktop.movieparty.companion.json";
  }
  if (command === "companion_remove_host") return null;
  return null;
});

const rootElement = document.getElementById("root");
if (!rootElement) throw new Error("companion fixture: no #root element");
function Fixture() {
  const [preferences, setPreferences] = useState<BrowserPreferences>({ ...DEFAULT_BROWSER, preferred: "safari" });
  return <MotionProvider>
    <main style={{ padding: "24px", maxWidth: "720px" }}>
      <h1>Companion</h1>
      <CompanionSettings preferences={preferences} availability={[]}
        onPreferences={setPreferences} saving={false} />
      {phase === "stale" && <button type="button" onClick={() => {
        released = true;
        releaseStatus?.(connected);
      }}>Release earlier status read</button>}
    </main>
  </MotionProvider>;
}
createRoot(rootElement).render(<Fixture />);

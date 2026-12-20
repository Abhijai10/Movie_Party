// Test-only IPC fixture for the companion settings section. Never imported by
// the production entry point.
//
// The real section talks to the Tauri backend, so it cannot render in a plain
// browser. This harness answers the same commands with a paired Safari status,
// which is the state the M7A work added, so the browser line and the Safari
// guidance can be looked at at phone and desktop widths.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC } from "@tauri-apps/api/mocks";
import { DEFAULT_BROWSER } from "../backend/browserPreferences";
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

mockIPC((command) => {
  if (command === "companion_status") return paired;
  if (command === "companion_new_code") return paired;
  if (command === "companion_start") return paired;
  if (command === "companion_stop") return { ...paired, listening: false };
  if (command === "companion_unlink") return { ...paired, paired: false, browser: null };
  if (command === "companion_install_chosen_host") {
    return "/Users/someone/Library/Application Support/Google/Chrome/NativeMessagingHosts/desktop.movieparty.companion.json";
  }
  if (command === "companion_remove_host") return null;
  return null;
});

const rootElement = document.getElementById("root");
if (!rootElement) throw new Error("companion fixture: no #root element");
createRoot(rootElement).render(
  <MotionProvider>
    <main style={{ padding: "24px", maxWidth: "720px" }}>
      <h1>Companion</h1>
      <CompanionSettings preferences={{ ...DEFAULT_BROWSER, preferred: "safari" }} availability={[]}
        onPreferences={() => {}} saving={false} />
    </main>
  </MotionProvider>,
);

// Temporary visual fixture — renders the provider chooser panel on its own so the
// panel can be inspected (and screenshotted) without driving the whole app.
// Not imported by the production entry point.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { ProviderContentChooser } from "../views/ProviderContentChooser";
import type { ProviderCapability } from "../backend/appRuntime";
import "../styles.css";

const capability: ProviderCapability = {
  id: "youtube",
  displayName: "YouTube",
  supportLevel: "SUPPORTED",
  titleResolution: "DIRECT_URL", playbackMethod: "YOUTUBE_EMBED",
  syncAvailable: true,
  sharedAvailable: false,
  sharedReason: "Off",
  verification: "LIVE_VERIFIED_MACOS_PARTIAL",
  actions: [
    {
      operation: "seek_command",
      evidence: "LIVE_VERIFIED",
      note: "Live run required the playhead to actually move.",
    },
    {
      operation: "title_resolution",
      evidence: "AUTOMATED_ONLY",
      note: "Adapter tests only; no live title search was exercised.",
    },
  ],
};

const snapshot = {
  browserReady: true,
  issue: null,
  suggestedTargetId: "tab-1",
  tabs: [
    {
      targetId: "tab-1",
      title: "The Grand Budapest Hotel — trailer",
      url: "https://www.youtube.com/watch?v=abc123def45",
      selected: true,
      identity: { providerId: "youtube", canonicalId: "abc123def45", title: "Trailer" },
    },
    {
      targetId: "tab-2",
      title: "YouTube home",
      url: "https://www.youtube.com/",
      selected: false,
      identity: null,
    },
  ],
};

mockWindows("main");
mockIPC((cmd) => {
  if (cmd === "provider_content_snapshot" || cmd === "get_provider_content") return snapshot;
  return snapshot;
});

function Fixture() {
  return (
    <div style={{ minHeight: "100vh", background: "#05050b", padding: 24 }}>
      <ProviderContentChooser
        capabilities={[capability]}
        providerId="youtube"
        onProviderChange={() => {}}
        onOpenProvider={() => Promise.resolve(true)}
        onCreateParty={() => Promise.resolve(true)}
        isCreating={false}
      />
    </div>
  );
}

const root = document.getElementById("root");
if (!root) throw new Error("Missing fixture root");
createRoot(root).render(
  <MotionProvider>
    <Fixture />
  </MotionProvider>,
);

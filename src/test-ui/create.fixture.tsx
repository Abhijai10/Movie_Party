// Test-only harness for the create-party preview, entered the way the Home
// starter enters it ("Watch a local movie"), so the folded source summary and
// the keyboard-reachable file picker can be inspected in a browser.
// Not imported by the production entry point.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useState } from "react";
import { CreatePartyView, type ProviderStatus } from "../views/CreatePartyView";
import "../styles.css";

mockWindows("main");
// Only the native file picker answers; everything else resolves to null, which
// is the real "no result" shape the screen already handles.
mockIPC((command) =>
  command === "pick_media_file"
    ? new URLSearchParams(window.location.search).has("long")
      ? "/fixture/movies/" + "A-very-long-synthetic-movie-title-".repeat(7) + "final.mkv"
      : "/Users/you/Movies/Inception.mkv"
    : null,
);

const provider = {
  id: "youtube",
  displayName: "YouTube",
  status: "READY",
  detail: null,
  browser: "READY",
  companion: "OFF",
} as unknown as ProviderStatus;

function Fixture() {
  const [note, setNote] = useState("");
  return (
    <div className="min-h-screen">
      <CreatePartyView
        isCreating={false}
        error={null}
        initialSource={new URLSearchParams(window.location.search).has("direct") ? "link" : "local"}
        providerCapabilities={[]}
        provider={provider}
        onBack={() => {
          setNote("back");
        }}
        onCreateParty={(request) => {
          setNote(`create:${request.source}`);
          return Promise.resolve(true);
        }}
        onOpenProvider={() => Promise.resolve(false)}
        onCheckProviderStatus={() => Promise.resolve(false)}
        onNavigateProviderTitle={() => Promise.resolve(false)}
      />
      <output data-testid="fixture-note" className="sr-only">
        {note}
      </output>
    </div>
  );
}

const rootElement = document.getElementById("root");
if (rootElement) createRoot(rootElement).render(<MotionProvider><Fixture /></MotionProvider>);

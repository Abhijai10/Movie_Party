import { mockLinkResolution } from "./w1LinkMock";
// Test-only harness for the create-party preview, entered the way the Home
// starter enters it ("Watch a local movie"), so the folded source summary and
// the keyboard-reachable file picker can be inspected in a browser.
// Not imported by the production entry point.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useState } from "react";
import { CreatePartyView } from "../views/CreatePartyView";
import "../styles.css";

mockWindows("main");
// The native link response is captured from the exact Rust classifier. The
// race fixture defers one already-owned response to exercise actual React
// stale-response handling; no external requests are made.
mockIPC((command, payload) => {
  if (command === "resolve_link_capability") {
    const decision = mockLinkResolution(payload);
    const request = payload as { url?: string };
    if (new URLSearchParams(location.search).has("w1-race") && request.url?.includes("token=synthetic")) {
      document.body.dataset.w1Delayed = "started";
      return new Promise(resolve => setTimeout(() => { document.body.dataset.w1Delayed = "finished"; resolve(decision); }, 450));
    }
    return decision;
  }
  return command === "pick_media_file"
    ? new URLSearchParams(window.location.search).has("long")
      ? "/fixture/movies/" + "A-very-long-synthetic-movie-title-".repeat(7) + "final.mkv"
      : "/Users/you/Movies/Inception.mkv"
    : null;
});

function Fixture() {
  const [note, setNote] = useState("");
  const [count, setCount] = useState(0);
  return (
    <div className="min-h-screen">
      <CreatePartyView
        isCreating={false}
        error={null}
        initialSource={new URLSearchParams(window.location.search).has("direct") ? "link" : "local"}
        providerCapabilities={[]}
        onBack={() => {
          setNote("back");
        }}
        onCreateParty={(request) => {
          setNote(`create:${request.source}`);
          setCount(v => v+1);
          return Promise.resolve(true);
        }}
      />
      <output data-testid="fixture-note" data-count={count} className="sr-only">
        {note}
      </output>
    </div>
  );
}

const rootElement = document.getElementById("root");
if (rootElement) createRoot(rootElement).render(<MotionProvider><Fixture /></MotionProvider>);

// Test-only IPC fixture. Never imported by the production entry point.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useState } from "react";
import { CreatePartyView } from "../views/CreatePartyView";
import { type ProviderCapability } from "../backend/appRuntime";
import { TMDB_TOKEN_STORAGE_KEY } from "../home/tmdbFeed";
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
      operation: "consensus_playback",
      evidence: "AUTOMATED_ONLY",
      note: "Loopback QUIC with synthetic observations.",
    },
    {
      operation: "two_device_sync",
      evidence: "UNVERIFIED",
      note: "No two-device session has ever run.",
    },
  ],
};
const query = new URLSearchParams(window.location.search);
if (query.has("discovery")) {
  localStorage.setItem(TMDB_TOKEN_STORAGE_KEY, "movie-party-test-catalogue");
  const fixtureResponse = (body: object, status = 200) =>
    new Response(JSON.stringify(body), { status, headers: { "content-type": "application/json" } });
  const fetchOriginal = window.fetch.bind(window);
  window.fetch = (input, options) => {
    const address = new URL(input instanceof Request ? input.url : String(input), location.href);
    if (address.hostname !== "api.themoviedb.org") return fetchOriginal(input, options);
    if (address.pathname.endsWith("/search/multi")) {
      if (address.searchParams.get("query") === "Fixture outage")
        return Promise.resolve(fixtureResponse({}, 429));
      return Promise.resolve(fixtureResponse({ results: [
        { media_type: "movie", id: 700, title: "Fixture Cinema", release_date: "2018-01-22" },
        { media_type: "tv", id: 700, name: "Fixture Cinema", first_air_date: "2024-01-22" },
      ] }));
    }
    if (address.pathname.endsWith("/tv/700/watch/providers")) {
      return Promise.resolve(fixtureResponse({ results: {
        IN: {
          flatrate: [{ provider_id: 119, provider_name: "Amazon Prime Video" }],
          free: [{ provider_id: 192, provider_name: "YouTube" }],
          ads: [{ provider_id: 192, provider_name: "YouTube" }],
          rent: [{ provider_id: 10, provider_name: "Amazon Video" }],
          buy: [{ provider_id: 10, provider_name: "Amazon Video" }],
        },
        GB: { buy: [{ provider_id: 10, provider_name: "Amazon Video UK" }] },
      } }));
    }
    return Promise.resolve(fixtureResponse({}, 404));
  };
}
mockWindows("main");
let releaseCreation: (() => void) | null = null;
mockIPC((command, payload) => {
  if (command === "open_official_provider_site" && payload && "providerId" in payload) {
    document.body.dataset.explicitProvider = String(payload.providerId);
  }
  if (command === "get_provider_content" || command === "open_provider_browser") {
    document.body.dataset.legacyProviderCalled = "true";
  }
  return null;
});
function Fixture() {
  const [creating, setCreating] = useState(false);
  const [result, setResult] = useState("No party created");
  const capabilities: ProviderCapability[] = [capability, { ...capability, id: "prime", displayName: "Prime Video", playbackMethod: "EXTERNAL_ONLY", syncAvailable: false, actions: [] }];
  return (
    <>
      <aside
        style={{
          padding: 12,
          background: "#181322",
          color: "white",
          position: "fixed",
          zIndex: 100,
          bottom: 0,
          right: 0,
          maxWidth: 440,
        }}
      >
        <strong>Isolated mocked IPC fixture</strong>
        <p>{result}</p>
        <button
          onClick={() => {
            releaseCreation?.();
          }}
        >
          Finish creation
        </button>
      </aside>
      <CreatePartyView
        initialSource={(query.has("theme-fixture") || query.has("discovery")) ? "stream" : undefined}
        isCreating={creating}
        error={null}
        providerCapabilities={capabilities}
        onBack={() => {
          setResult("Back requested");
        }}
        onCreateParty={(request) => {
          if (query.has("discovery") &&
            request.source !== "manualWebsite" && (request.source !== "youtube" ||
              request.url !== "https://www.youtube.com/watch?v=abcdefghijk")) {
            setResult("Incorrect creation source");
            return Promise.resolve(false);
          }
          setCreating(true);
          setResult(`Creating ${request.source}`);
          return new Promise((resolve) => {
            releaseCreation = () => {
              setResult(
                `Created ${request.source}`,
              );
              setCreating(false);
              resolve(true);
            };
          });
        }}
      />
    </>
  );
}
const root = document.getElementById("root");
if (!root) throw new Error("Missing fixture root");
createRoot(root).render(
  <MotionProvider>
    <Fixture />
  </MotionProvider>,
);

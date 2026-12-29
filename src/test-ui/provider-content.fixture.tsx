import { mockLinkResolution } from "./w1LinkMock";
// Test-only IPC fixture. Never imported by the production entry point.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useState } from "react";
import { CreatePartyView } from "../views/CreatePartyView";
import { SettingsView } from "../views/SettingsView";
import { providerRoomSnapshot } from "./room-fixture-state";
import { type ProviderCapability } from "../backend/appRuntime";
import { TMDB_TOKEN_STORAGE_KEY } from "../home/tmdbFeed";
import "../styles.css";

const capability: ProviderCapability = {
  id: "youtube",
  displayName: "YouTube",
  supportLevel: "PARTIAL",
  connectionState: "UNLINKED",
  titleResolution: "DIRECT_URL", playbackMethod: "YOUTUBE_EMBED",
  syncAvailable: true,
  sharedAvailable: false,
  sharedReason: "Off",
  verification: "NOT_LIVE_VERIFIED",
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
const services: ProviderCapability[] = [capability, ...([
  ["prime", "Prime Video"], ["netflix", "Netflix"], ["jiohotstar", "JioHotstar"],
] as const).map(([id, displayName]): ProviderCapability => ({
  ...capability, id, displayName, playbackMethod: "EXTERNAL_ONLY",
  supportLevel: "UNAVAILABLE", syncAvailable: false, connectionState: query.has("discovery") && id === "prime" ? "CONNECTED" : "UNLINKED",
  titleResolution: "EXTERNAL_TITLE_OR_HOME", actions: [],
}))];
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
    if (address.pathname.endsWith("/tv/700/season/2/episode/3")) {
      return Promise.resolve(fixtureResponse({ id: 203, name: "The exact fixture episode", season_number: 2, episode_number: 3, show_id: 700 }));
    }
    if (address.pathname.endsWith("/tv/700/season/2/episode/6")) {
      return new Promise((resolve) => { setTimeout(() => { resolve(fixtureResponse({ id: 206, name: "Delayed episode", season_number: 2, episode_number: 6, show_id: 700 })); }, 300); });
    }
    if (address.pathname.endsWith("/tv/700/season/2/episode/4")) {
      return Promise.resolve(fixtureResponse({ id: 204, name: "Wrong server installment", season_number: 2, episode_number: 9, show_id: 700 }));
    }
    if (address.pathname.endsWith("/tv/700/season/2/watch/providers")) {
      return new Promise((resolve) => { setTimeout(() => { resolve(fixtureResponse({results:{ GB:{flatrate:[{provider_id:8,provider_name:"Netflix"}]}, IN:{flatrate:[{provider_id:119,provider_name:"Amazon Prime Video"}]} }})); }, 180); });
    }
    if (address.pathname.endsWith("/movie/700/watch/providers")) {
      return Promise.resolve(fixtureResponse({ results: { IN: { free: [{ provider_id:192, provider_name: "YouTube" }] } } }));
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
let nextManualReturn = 0;
let pendingManualReturn: string | null = null;
mockIPC((command, payload) => {
  if (command === "resolve_link_capability") return mockLinkResolution(payload);
  if (command === "manual_provider_handoff") {
    const step = (payload as { step: { kind: string; provider?: string; title?: string; ticket?: string } }).step;
    if (step.kind === "discovery" && step.provider === "prime") {
      document.body.dataset.explicitProvider = step.provider;
      document.body.dataset.officialDiscovery = String(!step.title);
      document.body.dataset.explicitTitle = step.title ?? "";
      pendingManualReturn = "owned-manual-return-" + String(++nextManualReturn);
      return pendingManualReturn;
    }
    if (step.kind === "return" && pendingManualReturn && step.ticket === pendingManualReturn) {
      pendingManualReturn = null;
      document.body.dataset.manualReturn = "confirmed";
      return null;
    }
    throw Error("Unsupported owned provider fixture step.");
  }
  if (command === "manual_provider_connection") {
    const step = (payload as { step: { kind: string; provider?: string; title?: string; ticket?: string } }).step;
    const pending = (ticket: string) => ({ phase:"websiteSessionUnverified", accountStatus:"unverified", titleReady:false, ticket, remainingMs:600_000 });
    const inactive = (phase: "cancelled" | "unavailable") => ({phase, accountStatus:"unavailable", titleReady:false, ticket:null, remainingMs:null});
    if (step.kind === "discovery" && step.provider === "prime") {
      document.body.dataset.explicitProvider = step.provider;
      document.body.dataset.officialDiscovery = String(!step.title);
      document.body.dataset.explicitTitle = step.title ?? "";
      pendingManualReturn = "owned-manual-return-" + String(++nextManualReturn);
      return pending(pendingManualReturn);
    }
    if (!pendingManualReturn || step.ticket !== pendingManualReturn) return inactive("unavailable");
    if (step.kind === "status") {
      document.body.dataset.manualStatus = String(Number(document.body.dataset.manualStatus ?? "0") + 1);
      return pending(pendingManualReturn);
    }
    if (step.kind === "cancel") {
      pendingManualReturn = null;
      document.body.dataset.manualCancelled = String(Number(document.body.dataset.manualCancelled ?? "0") + 1);
      return inactive("cancelled");
    }
    if (step.kind === "return") {
      pendingManualReturn = null;
      document.body.dataset.manualReturn = "confirmed";
      return {phase:"manualReturnConfirmed",accountStatus:"unverified",titleReady:false,ticket:null,remainingMs:null};
    }
    return inactive("unavailable");
  }
  if (command === "open_official_provider_site" && payload && "providerId" in payload) {
    document.body.dataset.explicitProvider = String(payload.providerId);
    document.body.dataset.officialDiscovery = String("discovery" in payload && payload.discovery === true);
    document.body.dataset.explicitTitle = "videoUrl" in payload && typeof payload.videoUrl === "string" ? payload.videoUrl : "";
  }
  if (command === "reset_provider_session" && payload && "providerId" in payload && "confirmed" in payload) {
    document.body.dataset.profileCleanup = String(payload.providerId) + ":" + String(payload.confirmed);
    return providerRoomSnapshot;
  }
  if (command === "get_provider_capabilities") return services;
  if (command === "browser_preferences") return {preferred:"managed", overrides:{},connectionLabels:{},confirmedSetup:{}};
  if (command === "browser_availability") return [];
  if (command === "get_tailscale_readiness") return {state:"STOPPED",code:"MP-NET-TS-003",ip:null,deviceName:null,message:"Synthetic"};
  if (command === "app_metadata") return {appName:"Movie Party",appVersion:"0.9.13",gitSha:"fixture",protocolMajor:1,protocolMinor:0};
  if (command === "get_provider_content" || command === "open_provider_browser") {
    document.body.dataset.legacyProviderCalled = "true";
  }
  return null;
});
function Fixture() {
  const [creating, setCreating] = useState(false);
  const [result, setResult] = useState("No party created");
  const capabilities = services;
  if (query.has("m38-settings")) return <SettingsView snapshot={{
    ...providerRoomSnapshot, privacyMode: query.has("private"), room: { ...providerRoomSnapshot.room, active: query.has("active") },
  }} onBack={() => {}} />;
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
          pointerEvents: "none",
        }}
      >
        <strong>Isolated mocked IPC fixture</strong>
        <p>{result}</p>
        <button
          disabled={!creating}
          style={{ pointerEvents: creating ? "auto" : "none" }}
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

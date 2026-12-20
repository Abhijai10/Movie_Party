// Test-only IPC fixture. Never imported by the production entry point.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useState } from "react";
import { CreatePartyView } from "../views/CreatePartyView";
import { type ProviderCapability } from "../backend/appRuntime";
import { DEFAULT_BROWSER } from "../backend/browserPreferences";
import { TMDB_TOKEN_STORAGE_KEY } from "../home/tmdbFeed";
import type { ContentChooserSnapshot, ContentTab } from "../providers/contentChooser";
import "../styles.css";

const capability: ProviderCapability = {
  id: "youtube",
  displayName: "YouTube",
  supportLevel: "SUPPORTED",
  titleResolution: "DIRECT_URL",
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
const tabs: ContentTab[] = ["first", "second"].map((targetId, index) => ({
  targetId,
  title: `Fixture video ${String(index + 1)}`,
  identity: {
    providerId: "youtube",
    contentId: index ? "abcdefghijk" : "dQw4w9WgXcQ",
    allowedUrl: `https://www.youtube.com/watch?v=${index ? "abcdefghijk" : "dQw4w9WgXcQ"}`,
    playlistId: null,
  },
  thumbnailUrl: null,
  documentId: "fixture-document",
  focused: index === 1,
  visible: index === 1,
  playbackReady: true,
  player: { paused: false, positionMs: 1000, seeking: false, ended: false },
  issue: null,
  selectionKey: targetId,
}));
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
let state: ContentChooserSnapshot = {
  browserReady: false,
  tabs: [],
  suggestedTargetId: null,
  selected: null,
  confirmedKey: null,
  contentReady: false,
  issue: null,
};
let fail = false;
let calls = 0;
let releaseCreation: (() => void) | null = null;
mockIPC((command, payload) => {
  if (command === "get_provider_capabilities") return [capability];
  if (command === "browser_preferences") return DEFAULT_BROWSER;
  if (command === "get_provider_content") {
    calls++;
    if (fail) throw new Error("Fixture: managed browser closed. Reopen it.");
    return state;
  }
  if (command === "browse_provider_content") {
    if (payload && "input" in payload && String(payload.input).startsWith("javascript:"))
      throw new Error("Only provider HTTPS title or video URLs are supported.");
    return state;
  }
  if (command === "confirm_provider_content" || command === "prepare_provider_content") {
    if (!payload || !("targetId" in payload) || !("selectionKey" in payload))
      throw new Error("Missing confirmation");
    const tab = state.tabs.find(
      (t) => t.targetId === payload.targetId && t.selectionKey === payload.selectionKey,
    );
    if (!tab) throw new Error("Fixture: changed tab");
    const selected = { ...tab, player: { paused: true, positionMs: 1000, seeking: false, ended: false } };
    state = {
      ...state,
      tabs: state.tabs.map((entry) => entry === tab ? selected : entry),
      selected,
      confirmedKey: selected.selectionKey,
      contentReady: selected.playbackReady,
    };
    return state;
  }
  throw new Error(`Unexpected fixture IPC: ${command}`);
});
function Fixture() {
  const [creating, setCreating] = useState(false);
  const [result, setResult] = useState("No party created");
  const capabilities = [capability];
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
            fail = true;
          }}
        >
          Simulate browser crash
        </button>{" "}
        <button
          onClick={() => {
            state = {
              ...state,
              tabs: [],
              selected: null,
              confirmedKey: null,
              contentReady: false,
              issue: "Selected tab closed. Select again.",
            };
          }}
        >
          Close selected tab
        </button>{" "}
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
        onOpenProvider={(provider, destination) => {
          setResult("Opened " + provider + (destination?.title ? " search for " + destination.title : ""));
          fail = false;
          state = {
            ...state, browserReady: true, tabs, suggestedTargetId: "second",
            selected: null, confirmedKey: null, contentReady: false, issue: null,
          };
          return Promise.resolve(true);
        }}
        onCreateParty={(request) => {
          if (query.has("discovery") && (request.source !== "provider" ||
            request.providerId !== "youtube" || request.url !== "https://www.youtube.com/watch?v=abcdefghijk" ||
            request.selectionKey !== "second")) {
            setResult("Incorrect canonical creation source");
            return Promise.resolve(false);
          }
          setCreating(true);
          const before = calls;
          setResult(`Creating ${request.source}; no overlapping checks expected`);
          return new Promise((resolve) => {
            releaseCreation = () => {
              setResult(
                `Created ${request.source}; checks while creating: ${String(calls - before)}`,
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

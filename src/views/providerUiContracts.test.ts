import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { genericCandidateLabel, websiteSupportLabel } from "../providers/genericMediaLabel";

/**
 * The provider and YouTube surfaces must speak with one control voice.
 *
 * Batch 5 shipped a player whose panels mixed the app's `CinemaButton` pill with
 * plain `<button>` elements that CSS drew as rectangular, sentence-case boxes —
 * two button languages inside the same panel. These assertions are repository
 * invariants, so they belong in the suite that reads source files rather than
 * in a component test.
 */

/** Comments may name the forbidden thing without violating the rule. */
function code(text: string): string {
  return text.replace(/\/\*[\s\S]*?\*\//g, "").replace(/^\s*\/\/.*$/gm, "");
}

const CONTROLS = [
  "src/youtube/YoutubePanel.tsx",
  "src/providers/ProviderRoomStatus.tsx",
  "src/providers/ProviderGestureControl.tsx",
  "src/providers/GenericMediaChooser.tsx",
];

describe("provider and YouTube control uniformity", () => {
  it.each(CONTROLS)("%s drives every control through CinemaButton", (file) => {
    const source = code(readFileSync(file, "utf8"));
    expect(source).not.toContain("<button");
    expect(source).toContain("CinemaButton");
  });

  it("no rule redraws a provider-chooser control as a competing rectangle", () => {
    const css = readFileSync("src/styles.css", "utf8");
    const competing = [...css.matchAll(/\.provider-chooser[^{]*button[^{]*\{[^}]*\}/g)].filter(
      (rule) => /border-radius|background:\s*#/.test(rule[0]),
    );
    expect(competing).toEqual([]);
  });
});

/**
 * Readiness and social controls share a normal-flow board. These CSS layout
 * invariants supplement the hosted geometry assertions, which open both
 * chat and the call tile on the real Lobby at the minimum window width.
 */
describe("lobby layout at narrow and wide window widths", () => {
  const css = readFileSync("src/styles.css", "utf8");

  it("keeps the social controls in flow below the readiness actions", () => {
    expect(css).toMatch(/\.lobby-social \.lobby-social-dock\s*\{\s*position:\s*static/);
    expect(css).toMatch(/\.lobby-social :is\(\.chat-compose-bar,\.chat-bubble-stack\)\s*\{\s*position:\s*relative/);
    expect(css).toMatch(/\.lobby-social \.camera-card--inline\s*\{\s*position:\s*relative/);
  });

  it("gives the same unclipped board two elastic columns with room", () => {
    expect(css).toMatch(/\.lobby-board\s*\{\s*display:\s*grid;\s*grid-template-columns:\s*minmax\(0,1fr\)\s+minmax\(0,1fr\)/);
    expect(css).not.toMatch(/\.lobby-board\s*\{[^}]*\b(?:height|overflow):/);
  });

  it("stacks the board at the narrow layout breakpoint", () => {
    expect(css).toMatch(/@media\s*\(max-width:\s*880px\)\s*\{\s*\.lobby-board\s*\{\s*grid-template-columns:\s*1fr/);
  });
});

/**
 * Browser checks drive the provider-room fixture at 390px and assert the room
 * status copy. A regression once hid the fixture's audit bar below 1024px (its
 * toggles vanished at phone width), left the section label as an aria-label
 * only, and phrased manual sync for the host even on a guest's screen. These
 * assertions pin the reachable, readable behaviour.
 */
describe("provider room status passes browser checks at every width", () => {
  it("renders the section label as visible text, not only an aria-label", () => {
    const source = readFileSync("src/providers/ProviderRoomStatus.tsx", "utf8");
    expect(source).toMatch(/aria-label="Provider content loading"/);
    expect(source).toMatch(/>\s*Provider content loading\s*</);
  });

  it("addresses the guest when the host drives playback by hand", () => {
    const source = code(readFileSync("src/providers/ProviderRoomStatus.tsx", "utf8"));
    expect(source).toContain("Follow the host using your own browser controls.");
  });

  it("keeps the fixture audit bar reachable at phone width", () => {
    const fixture = readFileSync("src/test-ui/provider-room.fixture.tsx", "utf8");
    expect(fixture).not.toMatch(/\.fixture-audit-bar\s*\{[^}]*display:\s*none/);
  });
});

/**
 * M6A: a GENERIC_LINK room has no provider content selection, so the provider
 * status panel renders nothing there. Without a second surface the room's page
 * playback was invisible: the host saw a blank lobby even when several media
 * elements were fighting over the screen.
 */
describe("generic page playback surface (M6A)", () => {
  it("mounts the chooser in the lobby next to the provider panel", () => {
    const lobby = code(readFileSync("src/views/LobbyView.tsx", "utf8"));
    expect(lobby).toContain("GenericMediaChooser");
    expect(lobby).toMatch(/<GenericMediaChooser[\s\S]*?snapshot=\{snapshot\}/);
  });

  it("renders only for GENERIC_LINK rooms and never for provider rooms", () => {
    const source = code(readFileSync("src/providers/GenericMediaChooser.tsx", "utf8"));
    expect(source).toContain('snapshot.provider.mode !== "GENERIC_LINK"');
  });

  it("reaches discovery and selection through the backend wrappers", () => {
    const source = code(readFileSync("src/providers/GenericMediaChooser.tsx", "utf8"));
    expect(source).toContain("discoverGenericMedia");
    expect(source).toContain("selectGenericMedia(candidate.token)");
    const backend = code(readFileSync("src/backend/appRuntime.ts", "utf8"));
    expect(backend).toContain('invokeSnapshot("discover_generic_media"');
    expect(backend).toContain('invokeSnapshot("select_generic_media"');
  });

  it("explains every phase in words a host can act on", () => {
    const source = code(readFileSync("src/providers/GenericMediaChooser.tsx", "utf8"));
    expect(source).toContain("Looking for the player on this page");
    expect(source).toContain("Start the movie on the page, then check again");
    expect(source).toContain("Check the page again");
    expect(source).toContain('role="alert"');
  });

  it("labels native, unsupported and page-owned HLS honestly", () => {
    expect(websiteSupportLabel("hlsUnsupported")).toContain("stays manual");
    expect(websiteSupportLabel("hlsUnsupported")).toContain("does not bundle");
    expect(websiteSupportLabel("nativeHls")).toContain("native HLS");
    expect(websiteSupportLabel("directMedia")).toContain("Direct media");
    expect(websiteSupportLabel("playerUnsupported")).toContain("stays manual");
    expect(websiteSupportLabel(null)).toBeNull();
    const chooser = code(readFileSync("src/providers/GenericMediaChooser.tsx", "utf8"));
    const panel = code(readFileSync("src/providers/GenericSourcePanel.tsx", "utf8"));
    expect(chooser).toContain("websiteSupportLabel(media?.website)");
    // Lobby already renders this supported/limited label from the chooser.
    // The adjacent source actions must not repeat the same status.
    expect(code(readFileSync("src/views/LobbyView.tsx", "utf8"))).toContain("<GenericMediaChooser snapshot={snapshot}");
    expect(panel).not.toContain("websiteSupportLabel(media?.website)");
    expect(readFileSync("src/views/CreatePartyView.tsx", "utf8")).not.toContain(
      "HLS (.m3u8) and MP4 preferred",
    );
  });

  it("labels candidates from measurable facts, not page text", () => {
    const base = {
      kind: "video",
      visible: true,
      inViewport: true,
      area: 921_600,
      playing: false,
      paused: true,
      ended: false,
      muted: false,
      looped: false,
      volume: 1,
      readyState: 4,
      durationFinite: true,
      hasSource: true,
    };
    expect(genericCandidateLabel({ ...base, token: "mp:0:movie" })).toBe("Video #movie, paused");
    expect(genericCandidateLabel({ ...base, token: "mp:0:main", area: 1_500_000 })).toBe(
      "Video #main, large, paused",
    );
    expect(genericCandidateLabel({ ...base, token: "mp:1:ad", area: 4_096 })).toBe(
      "Video #ad, small, paused",
    );
    expect(
      genericCandidateLabel({ ...base, token: "mp:0:trailer", kind: "audio", area: 0 }),
    ).toBe("Audio track #trailer, paused");
    expect(
      genericCandidateLabel({ ...base, token: "mp:0:full", area: 1_500_000, playing: true, paused: false }),
    ).toBe("Video #full, large, playing");
  });
});

describe("P2 explicit website-room fallback", () => {
  it("offers a separate website action and keeps the private browser handoff on a submitted form", () => {
    const create = code(readFileSync("src/views/CreatePartyView.tsx", "utf8"));
    const lobby = code(readFileSync("src/views/LobbyView.tsx", "utf8"));
    const link = code(readFileSync("src/components/mp/DirectVideoLink.tsx", "utf8"));
    expect(create).toMatch(/onClick=\{\(\) => void onCreateParty\(\{ source: "manualWebsite" \}\)\}/);
    expect(lobby).toContain('snapshot.provider.mode === "MANUAL_WEBSITE"');
    expect(lobby).toContain('!snapshot.privacyMode && (manual || snapshot.directVideo?.ready === false)');
    expect(link).toContain("Open in my browser");
    expect(link).toContain("Video plays outside Movie Party");
    expect(link).toMatch(/onLink=\{\(url\) => \{[\s\S]*supplyDirectVideo\(url, !room, scope\)/);
    expect(link).toContain("const scope = { sessionGeneration, mediaId: room?.mediaId ?? null }");
    expect(link).toContain('intent={room ? "directRoom" : "manualRoom"} action={room ? "checkDirect" : "openExternal"}');
    expect(link).not.toContain("useEffect");
  });

  it("labels a manual website room and local companion honestly without granting native sync", () => {
    const lobby = code(readFileSync("src/views/LobbyView.tsx", "utf8"));
    const cue = code(readFileSync("src/components/mp/ManualCompanionCue.tsx", "utf8"));
    expect(lobby).toContain('label={manual ? "Manual playback" : "Strict sync"}');
    expect(lobby).toContain('!manual && <span>{bufferSeconds}s prepared</span>');
    expect(lobby).toContain('!hideChat && manualScope && <ManualCompanionCue key={manualScope}');
    expect(lobby).toContain("not automatic playback synchronization");
    expect(lobby).toContain("room={manual ? undefined : snapshot.directVideo ?? undefined}");
    expect(lobby).toContain("!manual && snapshot.youtube && <YoutubePanel");
    expect(lobby).toContain("Compact companion");
    expect(cue).toContain("Local cue only");
    expect(cue).toContain('document.addEventListener("visibilitychange"');
    expect(cue).not.toMatch(/invoke\(|requestPlayCountdown|sendChatMessage|setProvider|openOfficial/);
  });
  it("does not grant a remote document the desktop shell's capability", () => {
    const cap = JSON.parse(readFileSync("src-tauri/capabilities/default.json", "utf8")) as {windows?: unknown; remote?: unknown};
    const config = JSON.parse(readFileSync("src-tauri/tauri.conf.json", "utf8")) as {app: {security: {capabilities: unknown; csp: string}}};
    expect(cap.windows).toEqual(["main"]);
    expect(cap.remote).toBeUndefined();
    expect(config.app.security.capabilities).toEqual(["default"]);
    expect(config.app.security.csp).toContain("frame-src http://127.0.0.1:*");
  });
});

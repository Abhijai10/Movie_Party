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
  "src/views/ProviderContentChooser.tsx",
  "src/views/ProviderSessionReset.tsx",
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
 * The lobby board is a fixed-height composition. The friend-invite card made
 * the host column taller than a short window, pushing READY CHECK under the
 * floating chat/call dock; and the provider two-column split, applied at every
 * width, collapsed each column to one character per line on a phone.
 */
function mediaBlocks(css: string, query: string): string[] {
  const blocks: string[] = [];
  let from = 0;
  for (;;) {
    const start = css.indexOf(query, from);
    if (start === -1) return blocks;
    const open = css.indexOf("{", start);
    let depth = 0;
    let end = open;
    for (let i = open; i < css.length; i += 1) {
      if (css[i] === "{") depth += 1;
      else if (css[i] === "}") {
        depth -= 1;
        if (depth === 0) {
          end = i;
          break;
        }
      }
    }
    blocks.push(css.slice(open + 1, end));
    from = end + 1;
  }
}

describe("lobby board stays usable on a phone", () => {
  const css = readFileSync("src/styles.css", "utf8");

  it("marks the board so it can reserve the social dock strip", () => {
    expect(readFileSync("src/views/LobbyView.tsx", "utf8")).toContain("lobby-board");
    expect(css).toMatch(/main\.lobby-board \{\n {2}padding-bottom: 104px;/);
  });

  it("stacks the board into one column on phones", () => {
    const mobile = mediaBlocks(css, "@media (max-width: 1023px)").find((block) =>
      block.includes("main.lobby-board"),
    );
    expect(mobile).toBeDefined();
    expect(mobile).toMatch(/grid-template-columns: minmax\(0, 1fr\)/);
    expect(mobile).toMatch(/max-height: calc\(100vh - 208px\)/);
  });

  it("applies the provider two-column split on desktop only", () => {
    const blocks = mediaBlocks(css, "@media (min-width: 1024px)");
    const desktop = blocks.filter((block) => block.includes(".provider-room-lobby"));
    expect(desktop.length).toBe(1);
    expect(desktop[0]).toContain("grid-template-columns: minmax(0, 1fr) minmax(340px, 1fr)");
    const outside = blocks.reduce((rest, block) => rest.replace(block, ""), css);
    expect(outside).not.toMatch(/\.provider-room-lobby\s*\{[^}]*grid-template-columns/);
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
    expect(source).toContain("is driving playback by hand");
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
    expect(panel).toContain("websiteSupportLabel(media?.website)");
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

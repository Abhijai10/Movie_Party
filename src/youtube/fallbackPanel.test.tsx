import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { YoutubePanel } from "./YoutubePanel";
import type { AppSnapshot } from "../backend/appRuntime";
import { providerRoomSnapshot } from "../test-ui/room-fixture-state";

const youtube = {
  enabled: true,
  chosen: true,
  lease: null,
  metadata: null,
  command: null,
  error: null,
  managedFallback: false,
  canOpenManagedFallback: false,
};
const baseProvider = providerRoomSnapshot.providerContent;
if (!baseProvider?.selection) throw new Error("Invalid provider fixture");
const fixture: AppSnapshot = {
  ...providerRoomSnapshot,
  room: { ...providerRoomSnapshot.room, roomId: "owned-room", role: "HOST" },
  participants: [],
  provider: { ...providerRoomSnapshot.provider, readiness: "PLAYBACK_READY" },
  providerContent: { ...baseProvider, selection: {
    ...baseProvider.selection, provider: "youtube", title: "Public fixture",
  }, localState: "PLAYBACK_READY" },
  youtube,
};

function render(patch: Partial<NonNullable<AppSnapshot["youtube"]>>, privacyMode = false, lobby = false) {
  return renderToStaticMarkup(
    <YoutubePanel
      snapshot={{ ...fixture, privacyMode, youtube: { ...youtube, ...patch } }}
      onSnapshot={() => {}}
      lobbyActions={lobby ? { onOpenCinema: () => {}, onReady: () => {} } : undefined}
    />,
  );
}

it("labels the regular in-app route separately from unsynchronized official browsing", () => {
  const page = render({canOpenOfficialWindow: true});
  expect(page).toContain("Open YouTube separately");
  expect(page).toContain("Separate playback is not synced");
  expect(page).not.toContain("Switch to managed Chromium");
});

it("keeps the separate-site control visible but not actionable without local room permission", () => {
  const control = (page: string) => page.match(/<button[^>]*aria-label="Open YouTube separately"[^>]*>/)?.[0];
  expect(control(render({ canOpenOfficialWindow: false }))).toContain("disabled");
  expect(control(render({ canOpenOfficialWindow: true }))).not.toContain("disabled");
});

it("only offers the distinct managed choice when the verified runtime permits it", () => {
  expect(render({ error: 5, canOpenManagedFallback: true })).toContain(
    "Switch to managed Chromium",
  );
  expect(render({ error: 150 })).not.toContain("Switch to managed Chromium");
  const privatePage = render({ error: 5, canOpenManagedFallback: true }, true);
  expect(privatePage).not.toContain("Switch to managed Chromium");
  expect(privatePage).not.toContain("Open YouTube separately");
});

it("labels the outside player and provides a way back without claiming launch is Ready", () => {
  const page = render({ enabled: false, managedFallback: true, error: 5 });
  expect(page).toContain("Video is outside Movie Party");
  expect(page).toContain("Wait for Ready here.");
  expect(page).toContain("Use in-app YouTube player");
  expect(page).not.toContain("This WebView could not play");
});

it("shows but guards Cinema while previewing; offers it for a confirmed video", () => {
  const pending = render({ previewVideoId: "abcdefghijk" }, false, true);
  expect(pending).toMatch(/<button[^>]*disabled=""[^>]*data-testid="youtube-open-cinema"/);
  expect(pending).toContain("then pause it");
  const verified = render({}, false, true);
  expect(verified).toContain('data-testid="youtube-ready-check"');
  expect(verified).not.toMatch(/<button[^>]*disabled=""[^>]*data-testid="youtube-open-cinema"/);
  const denied = render({ error: 150 }, false, true);
  expect(denied).toMatch(/<button[^>]*disabled=""[^>]*data-testid="youtube-open-cinema"/);
  expect(denied).toContain("does not allow embedded playback");
});

it("does not trust prior readiness during the private managed-player return", () => {
  const pending = render({ returningFromManaged: true }, false, true);
  expect(pending).toContain("Confirming paused return");
  expect(pending).toMatch(/<button[^>]*disabled=""[^>]*data-testid="youtube-open-cinema"/);
  expect(pending).not.toContain('data-testid="youtube-ready-check"');
});

it("does not recommend separate playback when the native capability is off", () => {
  const message = (allow: boolean) => render({ error: 150, canOpenOfficialWindow: allow },false,true).match(/<p role="alert"[^>]*>([^<]*)<\/p>/)?.[1];
  expect(message(false)).toContain("Choose another video");
  expect(message(false)).not.toContain("Open YouTube separately");
  expect(message(true)).toContain("Open YouTube separately");
});


it("an unknown reported provider error cannot leave stale Ready or Cinema available", () => {
  const unknown = render({ error: 999, canOpenOfficialWindow: true }, false, true);
  expect(unknown).toContain("YouTube reported an unrecognized playback error");
  expect(unknown).toMatch(/<button[^>]*disabled=""[^>]*data-testid="youtube-open-cinema"/);
  expect(unknown).not.toContain('data-testid="youtube-ready-check"');
});

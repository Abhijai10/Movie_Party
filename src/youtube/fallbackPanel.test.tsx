import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { YoutubePanel } from "./YoutubePanel";
import type { AppSnapshot } from "../backend/appRuntime";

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
const fixture: AppSnapshot = {
  room: { roomId: "owned-room" },
  providerContent: { selection: { provider: "youtube", title: "Public fixture" } },
  youtube,
} as AppSnapshot;

function render(patch: Partial<NonNullable<AppSnapshot["youtube"]>>, privacyMode = false) {
  return renderToStaticMarkup(
    <YoutubePanel
      snapshot={{ ...fixture, privacyMode, youtube: { ...youtube, ...patch } }}
      onSnapshot={() => {}}
    />,
  );
}

it("labels the regular in-app route separately from unsynchronized official browsing", () => {
  const page = render({});
  expect(page).toContain("Open YouTube separately");
  expect(page).toContain("won’t sync its controls");
  expect(page).not.toContain("Switch to managed Chromium");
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
  expect(page).toContain("wait for Movie Party to confirm Ready");
  expect(page).toContain("Use in-app YouTube player");
  expect(page).not.toContain("This WebView could not play");
});

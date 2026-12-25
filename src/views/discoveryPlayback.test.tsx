import { renderToStaticMarkup } from "react-dom/server";
import { expect, it } from "vitest";
import { resumeActionCopy } from "./HomeView";
import { StreamingPartySetup } from "./StreamingPartySetup";
import type { ProviderResume } from "../backend/appRuntime";

function render(resume: ProviderResume | null) {
  return renderToStaticMarkup(<StreamingPartySetup capabilities={[]} resume={resume} onCreateParty={() => Promise.resolve(false)} onPasteLink={() => {}} creating={false} />);
}

it("keeps public video checking and both attributions available without a catalogue or capabilities", () => {
  const display = render(null);
  expect(display).toContain("tmdb-attribution");
  expect(display).toContain("JustWatch");
  expect(display).toContain("Paste a YouTube link");
  expect(display).not.toContain("Check in room");
  expect(display).toContain("independent of the catalogue");
  expect(display).not.toContain("Switch to managed Chromium");
});

it("keeps the saved public-video check distinct from the provider website action", () => {
  const saved = {
    sessionId: "fixture-1", title: "Saved fixture", positionMs: 20_000, durationMs: 90_000,
    url: "https://www.youtube.com/watch?v=abcdefghijk",
  };
  const publicVideo = render({ ...saved, providerId: "youtube" });
  expect(publicVideo).toContain("Check saved video in Cinema");
  expect(publicVideo).toContain("not restored automatically");
  expect(publicVideo).not.toContain("Open saved title on its service");
  const provider = render({ ...saved, providerId: "netflix", url: "https://www.netflix.com/watch/12345678?ep=89012345" });
  expect(provider).toContain("Open saved title on its service");
  expect(provider).toContain("Start manual website room");
  expect(provider).not.toContain("Check saved video in Cinema");
});

it("does not present typed website, provider or direct history as a local continue action", () => {
  expect(resumeActionCopy("localFile").action).toBe("Continue");
  expect(resumeActionCopy("directVideo").action).toBe("Check link");
  expect(resumeActionCopy("youtube").action).toBe("Check saved video");
  expect(resumeActionCopy("link").action).toBe("Open website room");
  expect(resumeActionCopy("provider").action).toBe("Review saved title");
});

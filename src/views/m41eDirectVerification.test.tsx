import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { DirectVideoLink } from "../components/mp/DirectVideoLink";
import { CreatePartyView } from "./CreatePartyView";
import type { AppSnapshot, ExactProgress } from "../backend/appRuntime";

const progress: ExactProgress = {
  totalBytes: 10_000_000, verifiedBytes: 2_000_000,
  elapsedMs: 2_000, measuredBytesPerSecond: 1_000_000, estimatedSeconds: 8,
};
const room = { mediaId: "direct-v3:"+ "a".repeat(64), title: "Video link",
  durationMs: 3000, ready: false, checking: true, checkId: "opaque-fixture-01", progress };
const markup = (value: NonNullable<AppSnapshot["directVideo"]>) =>
  renderToStaticMarkup(<DirectVideoLink sessionGeneration={7} room={value} onSnapshot={() => {}} />);

describe("M41E exact direct verification projection", () => {
  it("renders only scoped counts, estimated duration and actual check cancellation", () => {
    const html = markup(room);
    expect(html).toContain("2.0");
    expect(html).toContain("10.0");
    expect(html).toContain("8.0");
    expect(html).toContain("120s limit");
    expect(html).toContain("Cancel check");
    expect(html).not.toContain("opaque-fixture-01");
    const completed = markup({ ...room, checking: false, progress: undefined, checkId: undefined });
    expect(completed).not.toContain("Cancel check");
    expect(completed).toContain("4 GiB at 10 Mbps");
  });
  it("keeps independent sampled HLS and exact MP4/WebM explanations truthful", () => {
    const hls = markup({ ...room, mediaId: "direct-v5:"+ "b".repeat(64), checking: false, checkId: undefined, progress: undefined });
    expect(hls).toMatch(/Mac.*mpv/i);
    expect(hls).toMatch(/sampled/i);
    expect(hls).not.toContain("Cancel check");
  });
  it("renders current creation's real progress without another source or raw link", () => {
    const html=renderToStaticMarkup(<CreatePartyView isCreating={true} initialSource="link" directVerification={progress}
      error={null} providerCapabilities={[]} onBack={()=>{}} onCreateParty={()=>Promise.resolve(false)} />);
    expect(html).toContain("2.0");
    expect(html).toContain("10.0");
    expect(html).toContain("120s limit");
    expect(html).toContain("Checking video");
  });
});

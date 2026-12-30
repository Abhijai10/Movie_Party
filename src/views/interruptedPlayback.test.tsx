import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import type { ResumeView } from "../backend/appRuntime";
import { HomeView } from "./HomeView";

const noop = () => undefined;
const saved: ResumeView = {
  sessionId: "owned-resume",
  mediaId: "owned-video",
  mediaTitle: "Saved local movie",
  sourceKind: "localFile",
  sourceLabel: null,
  positionMs: 93000,
  durationMs: 200000,
  participants: [],
  updatedAtMs: 1000,
  roomId: null,
  canResume: true,
  blocked: null,
};

function home(candidate: ResumeView, resumingSessionId: string | null = null, resumeNotice: string | null = null) {
  return renderToStaticMarkup(<HomeView
    onCreate={noop} onJoin={noop} upcoming={[]} preloadProgress={{}}
    mediaNameById={(id) => id} onOpenSettings={noop} onOpenSchedule={noop}
    onOpenFriends={noop} onOpenWatchlist={noop} onOpenDiscover={noop}
    resumeCandidates={[candidate]} resumingSessionId={resumingSessionId}
    onResume={noop} onDismissResume={noop} onClearResume={noop}
    onRefreshResume={noop} resumeNotice={resumeNotice}
  />);
}

describe("M41 S8 interrupted playback is an explicit local choice", () => {
  it("keeps legacy and ordinary history appearance unchanged", () => {
    const markup = home(saved);
    expect(markup).toContain("1:33 in");
    expect(markup).toContain(">Not now</button>");
    expect(markup).toContain(">Continue</button>");
    expect(markup).not.toContain("Interrupted playback");
  });

  it("labels last saved progress and offers explicit Resume or Dismiss", () => {
    const markup = home({...saved, interruptedPlayback: true});
    expect(markup).toContain("1:33 saved");
    expect(markup).toContain("Interrupted playback · Last saved position");
    expect(markup).toContain(">Dismiss</button>");
    expect(markup).toContain(">Resume</button>");
    expect(markup).not.toContain(">Not now</button>");
  });

  it("continues existing missing-source and resumable-range rules", () => {
    const missing = home({...saved, interruptedPlayback: true, canResume: false, blocked: "mediaMissing"});
    expect(missing).toContain("The file for this movie is no longer on this device.");
    expect(missing).not.toContain('data-testid="resume-continue-owned-resume"');
    expect(missing).toContain(">Dismiss</button>");
    const finish = home({...saved, interruptedPlayback: true, canResume: false, blocked: "finished"});
    expect(finish).toContain("The last saved position is outside the resumable range.");
    expect(finish).not.toContain("This movie was watched to the end.");
    expect(finish).not.toContain('data-testid="resume-continue-owned-resume"');
  });

  it("keeps source-specific verification controls rather than implying direct playback", () => {
    const markup = home({...saved, interruptedPlayback: true, sourceKind: "directVideo"});
    expect(markup).toContain(">Check link</button>");
    expect(markup).not.toContain(">Resume</button>");
  });

  it("does not surface an uncertain partial list while local history is unavailable", () => {
    const markup = home({...saved, interruptedPlayback: true}, null, "History unavailable.");
    expect(markup).toContain("History unavailable.");
    expect(markup).toContain(">Retry</button>");
    expect(markup).not.toContain('data-testid="resume-card-owned-resume"');
  });

  it("uses the existing Opening state rather than a repeated Resume action", () => {
    const markup = home({...saved, interruptedPlayback: true}, saved.sessionId);
    expect(markup).toContain(">Opening…</button>");
    expect(markup).not.toContain(">Resume</button>");
    expect(markup).toMatch(/<button[^>]*disabled=""[^>]*data-testid="resume-continue-owned-resume"/);
  });
});

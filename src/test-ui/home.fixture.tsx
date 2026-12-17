// Test-only harness for the home preview. Never imported by production.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { useState, type JSX } from "react";
import { HomeView } from "../views/HomeView";
import type { ResumeView, StoredSchedule } from "../backend/appRuntime";
import "../styles.css";

const upcoming: StoredSchedule[] = [];

/** M9B: one reopenable party and one whose file left this device. */
const resumeCandidates: ResumeView[] = [
  {
    sessionId: "resume-1",
    mediaId: "/Movies/grand-budapest.mkv",
    mediaTitle: "The Grand Budapest Hotel",
    sourceKind: "localFile",
    sourceLabel: null,
    positionMs: 2_145_000,
    durationMs: 5_940_000,
    participants: ["You", "Ananya"],
    updatedAtMs: 1_767_000_000_000,
    roomId: "room-1",
    canResume: true,
    blocked: null,
  },
  {
    sessionId: "resume-2",
    mediaId: "/Movies/gone.mkv",
    mediaTitle:
      "An Extremely Long Movie Title That Should Truncate Rather Than Push The Buttons Off Screen",
    sourceKind: "localFile",
    sourceLabel: null,
    positionMs: 600_000,
    durationMs: 7_200_000,
    participants: [],
    updatedAtMs: 1_766_000_000_000,
    roomId: "room-2",
    canResume: false,
    blocked: "mediaMissing",
  },
];

function Fixture(): JSX.Element {
  const [note, setNote] = useState("");

  return (
    <div className="min-h-screen flex flex-col">
      <HomeView
        onCreate={(source) => {
          setNote(`create:${source ?? "none"}`);
        }}
        onJoin={() => {
          setNote("join");
        }}
        upcoming={upcoming}
        preloadProgress={{}}
        mediaNameById={() => ""}
        onOpenSettings={() => {
          setNote("settings");
        }}
        onOpenSchedule={() => {
          setNote("schedule");
        }}
        onOpenFriends={() => {
          setNote("friends");
        }}
        onOpenWatchlist={() => {
          setNote("watchlist");
        }}
        onOpenDiscover={() => {
          setNote("discover");
        }}
        onCancelSchedule={(scheduleId) => {
          setNote(`cancel:${scheduleId}`);
        }}
        resumeCandidates={resumeCandidates}
        resumingSessionId={note === "resume:resume-1" ? "resume-1" : null}
        onResume={(candidate) => {
          setNote(`resume:${candidate.sessionId}`);
        }}
        onDismissResume={(sessionId) => {
          setNote(`dismiss:${sessionId}`);
        }}
        onClearResume={() => {
          setNote("clear-resume");
        }}
      />
      {/* Async outcome surface the browser checks can assert on. */}
      <output data-testid="fixture-note" className="sr-only">
        {note}
      </output>
    </div>
  );
}

const rootElement = document.getElementById("root");
if (rootElement)
  createRoot(rootElement).render(
    <MotionProvider>
      <Fixture />
    </MotionProvider>,
  );

// Test-only harness for the home preview. Never imported by production.
import { createRoot } from "react-dom/client";
import { useState, type JSX } from "react";
import { HomeView } from "../views/HomeView";
import type { StoredSchedule } from "../backend/appRuntime";
import "../styles.css";

const upcoming: StoredSchedule[] = [];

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
        onCancelSchedule={(scheduleId) => {
          setNote(`cancel:${scheduleId}`);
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
if (rootElement) createRoot(rootElement).render(<Fixture />);

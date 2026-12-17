// Test-only IPC fixture. Never imported by the production entry point.
//
// The watchlist depends on a real SQLite database behind Tauri commands, so
// the screen is rendered against a small in-memory list here to check layout,
// keyboard reachability and the empty/proposed/watched states at phone and
// desktop widths.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useState, type JSX } from "react";
import { WatchlistView } from "../views/WatchlistView";
import type { WatchlistEntry } from "../backend/appRuntime";
import "../styles.css";

mockWindows("main");

const now = Date.now();

let entries: WatchlistEntry[] = [
  {
    entryId: "dune",
    title: "Dune: Part Two",
    year: 2024,
    tmdbId: 693_134,
    posterPath: null,
    sourceKind: "localFile",
    mediaId: "dune-part-two.mkv",
    priority: 3,
    watched: false,
    addedByDeviceId: "device-a",
    addedByName: "Abhisar",
    createdAtMs: now - 60_000,
    updatedAtMs: now - 60_000,
    updatedByDeviceId: "device-a",
    deleted: false,
  },
  {
    entryId: "heat",
    title: "Heat",
    year: 1995,
    tmdbId: 949,
    posterPath: null,
    sourceKind: "online",
    mediaId: null,
    priority: 2,
    watched: false,
    addedByDeviceId: "device-b",
    addedByName: "Priya",
    createdAtMs: now - 30_000,
    updatedAtMs: now - 30_000,
    updatedByDeviceId: "device-b",
    deleted: false,
  },
  {
    entryId: "alien",
    title: "Alien",
    year: 1979,
    tmdbId: 348,
    posterPath: null,
    sourceKind: "online",
    mediaId: null,
    priority: 1,
    watched: true,
    addedByDeviceId: "device-a",
    addedByName: "Abhisar",
    createdAtMs: now - 10_000,
    updatedAtMs: now - 10_000,
    updatedByDeviceId: "device-a",
    deleted: false,
  },
];

function live(): WatchlistEntry[] {
  return entries.filter((entry) => !entry.deleted);
}

function stamp(entry: WatchlistEntry): WatchlistEntry {
  return { ...entry, updatedAtMs: Date.now(), updatedByDeviceId: "device-a" };
}

mockIPC((command, payload) => {
  switch (command) {
    case "list_watchlist":
      return [...live()];
    case "add_watchlist_entry": {
      const input = (payload as { input: { title: string; year: number | null } }).input;
      const created: WatchlistEntry = {
        entryId: `new-${String(Date.now())}`,
        title: input.title,
        year: input.year,
        tmdbId: null,
        posterPath: null,
        sourceKind: "online",
        mediaId: null,
        priority: live().length + 1,
        watched: false,
        addedByDeviceId: "device-a",
        addedByName: "Abhisar",
        createdAtMs: Date.now(),
        updatedAtMs: Date.now(),
        updatedByDeviceId: "device-a",
        deleted: false,
      };
      entries = [created, ...entries];
      return [...live()];
    }
    case "set_watchlist_watched": {
      const { entryId, watched } = payload as { entryId: string; watched: boolean };
      entries = entries.map((entry) => (entry.entryId === entryId ? stamp({ ...entry, watched }) : entry));
      return [...live()];
    }
    case "remove_watchlist_entry": {
      const { entryId } = payload as { entryId: string };
      entries = entries.map((entry) =>
        entry.entryId === entryId ? stamp({ ...entry, deleted: true }) : entry,
      );
      return [...live()];
    }
    case "move_watchlist_entry": {
      const { entryId, delta } = payload as { entryId: string; delta: number };
      const list = live();
      const index = list.findIndex((entry) => entry.entryId === entryId);
      const target = index + delta;
      if (index >= 0 && target >= 0 && target < list.length) {
        const [moved] = list.splice(index, 1);
        if (moved) list.splice(target, 0, moved);
        const priorities = new Map(list.map((entry, rank) => [entry.entryId, list.length - rank]));
        entries = entries.map((entry) => {
          const next = priorities.get(entry.entryId);
          return next !== undefined && next !== entry.priority
            ? stamp({ ...entry, priority: next })
            : entry;
        });
      }
      return [...live()];
    }
    case "pick_media_file":
      return "/Users/example/Movies/dune-part-two.mkv";
    default:
      return null;
  }
});

function Fixture(): JSX.Element {
  const [note, setNote] = useState("");
  return (
    <div>
      <WatchlistView
        onBack={() => {
          setNote("back");
        }}
        onSchedule={(entry) => {
          setNote(`schedule:${entry.entryId}`);
        }}
      />
      <output data-testid="fixture-note" className="sr-only">
        {note}
      </output>
    </div>
  );
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<MotionProvider><Fixture /></MotionProvider>);

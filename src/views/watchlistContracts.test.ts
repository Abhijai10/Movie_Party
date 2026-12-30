import { readFileSync } from "node:fs";
import { fileURLToPath } from "node:url";
import { describe, expect, it } from "vitest";
import { splitWatchlist, visibleMoveScope, watchlistErrorCopy, watchlistSelectionCurrent } from "./WatchlistView";
import type { WatchlistEntry } from "../backend/appRuntime";

function read(path: string): string {
  return readFileSync(fileURLToPath(new URL(path, import.meta.url)), "utf8");
}

function entry(overrides: Partial<WatchlistEntry>): WatchlistEntry {
  return {
    entryId: "a",
    title: "Dune",
    year: 2021,
    tmdbId: null,
    posterPath: null,
    sourceKind: "online",
    mediaId: null,
    priority: 1,
    watched: false,
    addedByDeviceId: "device-a",
    addedByName: "Ada",
    createdAtMs: 1_000,
    updatedAtMs: 1_000,
    updatedByDeviceId: "device-a",
    deleted: false,
    ...overrides,
  };
}

describe("watchlist screen contracts", () => {
  it("splits proposed and watched without reordering either", () => {
    const entries = [
      entry({ entryId: "1", title: "Dune" }),
      entry({ entryId: "2", title: "Heat", watched: true }),
      entry({ entryId: "3", title: "Alien" }),
    ];
    const { proposed, watched } = splitWatchlist(entries);
    expect(proposed.map((item) => item.title)).toEqual(["Dune", "Alien"]);
    expect(watched.map((item) => item.title)).toEqual(["Heat"]);
  });

  it("passes the exact visible unwatched neighbour across an interleaved watched row", () => {
    const a = entry({entryId:"a",title:"A",priority:3});
    const w = entry({entryId:"w",title:"W",priority:2,watched:true});
    const b = entry({entryId:"b",title:"B",priority:1});
    const {proposed} = splitWatchlist([a,w,b]);
    expect(visibleMoveScope(proposed,1,-1)).toEqual({entry:b,neighbor:a,delta:-1});
    expect(visibleMoveScope(proposed,0,1)).toEqual({entry:a,neighbor:b,delta:1});
    expect(visibleMoveScope(proposed,0,-1)).toBeNull();
    expect(visibleMoveScope(proposed,1,1)).toBeNull();
    expect(visibleMoveScope([a,w],0,1)).toBeNull();
    expect(visibleMoveScope([a,{...b,deleted:true}],0,1)).toBeNull();
  });

  it("uses exact displayed full rows and never selects a retained overflow neighbour", () => {
    const rows=Array.from({length:201},(_,i)=>entry({entryId:String(i),title:"Owned "+String(i),priority:201-i}));
    const proposed=splitWatchlist(rows.slice(0,200)).proposed;
    const scope=visibleMoveScope(proposed,198,1);
    expect(scope).toEqual({entry:rows[198],neighbor:rows[199],delta:1});
    expect(visibleMoveScope(proposed,199,1)).toBeNull();
    const equalStampPeer={...rows[199],title:"Different same-stamp title"};
    expect(scope?.neighbor.updatedAtMs).toBe(equalStampPeer.updatedAtMs);
    expect(scope?.neighbor).not.toEqual(equalStampPeer);
  });

  it("the displayed arrows use scoped adjacency; saved promotion retains global move", () => {
    const source = read("./WatchlistView.tsx");
    const backend = read("../backend/appRuntime.ts");
    const rust = read("../../src-tauri/src/lib.rs");
    expect(source).toContain("visibleMoveScope(sections.proposed, index, delta)");
    expect(source).toContain("moveWatchlistProposedEntry(scope)");
    expect(source).toContain("()=>{moveProposed(-1);}");
    expect(source).toContain("()=>{moveProposed(1);}");
    expect(source).toContain("move(-(ACTIVE_LIMIT+index))");
    expect(source).toContain("moveWatchlistEntry(id,delta)");
    expect(source).toContain('if (code.includes("MP-WATCH-012")) await refresh();');
    expect(backend).toContain('"move_watchlist_proposed_entry", { scope }');
    expect(backend).toContain('"move_watchlist_entry", { entryId, delta }');
    expect(rust).toContain("move_watchlist_proposed_entry,");
    expect(rust).toContain("runtime.move_watchlist_proposed_entry(&scope)");
    expect(rust).toContain("runtime.move_watchlist_entry(&entry_id, delta)");
  });

  it("opens Movie night only for the identical current active unwatched movie", () => {
    const selected = entry({entryId:"chosen",title:"Fixture movie",mediaId:"fixture.mkv",sourceKind:"localFile"});
    const ready = (rows: WatchlistEntry[], epoch=7) => ({kind:"ready" as const,entries:rows,epoch});
    const matches = (rows: WatchlistEntry[]) => watchlistSelectionCurrent(ready(rows),7,selected);
    expect(matches([{...selected}])).toBe(true);
    expect(matches([Object.fromEntries(Object.entries(selected).reverse()) as WatchlistEntry])).toBe(true);
    for (const changed of [
      {title:"New title"},{year:2001},{tmdbId:71},{posterPath:"fixture.png"},
      {sourceKind:"online"},{mediaId:"replacement.mkv"},{priority:2},
      {watched:true},{deleted:true},{addedByDeviceId:"another"},{addedByName:"Other name"},
      {createdAtMs:8},{updatedAtMs:8},{updatedByDeviceId:"different"},
    ]) {
      expect(matches([{...selected,...changed}]),`changed ${Object.keys(changed).join(",")}`).toBe(false);
    }
    expect(matches([])).toBe(false);
    const other=Array.from({length:200},(_,i)=>entry({entryId:String(i),title:"Fixture other "+String(i)}));
    expect(matches([...other.slice(0,199),selected])).toBe(true);
    expect(matches([...other,selected])).toBe(false);
    expect(watchlistSelectionCurrent(ready([selected]),8,selected)).toBe(false);
    expect(watchlistSelectionCurrent({kind:"loading"},7,selected)).toBe(false);
    expect(watchlistSelectionCurrent({kind:"error",message:"read failed"},7,selected)).toBe(false);
    expect(watchlistSelectionCurrent(ready([{...selected}],8),8,selected)).toBe(true);
  });

  it("checks current list generation before and after local file resolution and offers a retry", () => {
    const source=read("./WatchlistView.tsx");
    expect(source).toContain('setLoad({ kind: "ready", entries, epoch })');
    expect(source).toContain('setLoad({ kind: "ready", entries: next, epoch })');
    expect(source).toContain("watchlistSelectionCurrent(currentLoad.current,readEpoch.current,entry)");
    expect(source).toContain("if(!current()){retry();return;}");
    expect(source).toContain("if(!alive.current||scheduleEpoch.current!==epoch)return;");
    expect(source).toContain("if(current())onSchedule(entry,path);else retry();");
    expect(source).toContain("The watchlist changed. Choose the movie again.");
    expect(source).toContain('void resolveWatchlistFile(id).then(open,()=>{open(null);});');
  });

  it("explains each backend watchlist code in plain words", () => {
    expect(watchlistErrorCopy("MP-WATCH-001 empty title")).toContain("title");
    expect(watchlistErrorCopy("MP-WATCH-008 unknown entry")).toContain("another device");
    expect(watchlistErrorCopy("MP-WATCH-012 visible watchlist order changed")).toContain("order changed");
    expect(watchlistErrorCopy("MP-STORE-001 io")).toContain("could not be saved");
    expect(watchlistErrorCopy("something else")).toContain("Try again");
  });

  it("calls the real backend commands, never a local stub", () => {
    const view = read("./WatchlistView.tsx");
    for (const command of [
      "listWatchlist",
      "addWatchlistEntry",
      "moveWatchlistEntry",
      "setWatchlistWatched",
      "removeWatchlistEntry",
    ]) {
      expect(view).toContain(command);
    }
    // A locally invented list would make the screen lie about persistence.
    expect(view).not.toContain("localStorage");
  });

  it("offers manual entry as the fallback when movie search is unavailable", () => {
    const view = read("./WatchlistView.tsx");
    expect(view).toContain("searchTmdbMovies");
    expect(view).toContain("Movie search is unavailable right now");
    // The add button stays enabled on a plain title.
    expect(view).toContain('disabled={busy || associationPending || draft.title.trim().length === 0}');
  });

  it("labels every icon-only control for screen readers", () => {
    const view = read("./WatchlistView.tsx");
    expect(view).toContain("iconButton(ArrowUp,`Move ${title} up`");
    expect(view).toContain("iconButton(ArrowDown,`Move ${title} down`");
    expect(view).toContain("iconButton(Trash2,`Remove ${title} from the list`");
    expect(view).toContain("aria-label={label}");
    expect(view).toContain("aria-pressed={pressed}");
    expect(view).toContain('false,"watched",watched');
  });

  it("a proposal keeps the local file path on this device", () => {
    const view = read("./WatchlistView.tsx");
    // Only the basename is stored/synced; the full path must never travel.
    expect(view).toContain("pickWatchlistFile");
    expect(view).toContain("The basename is all a friend needs");
  });

  it("is reachable from Home and mounted by the shell", () => {
    const home = read("./HomeView.tsx");
    expect(home).toContain('testId="home-watchlist-btn"');
    expect(home).toContain("onOpenWatchlist");
    const shell = read("../components/AppShell.tsx");
    expect(shell).toContain('import { WatchlistView } from "../views/WatchlistView";');
    expect(shell).toContain('if (appScreen === "WATCHLIST")');
    expect(shell).toContain("onOpenWatchlist={goWatchlist}");
  });

  it("the backend binding names match the Tauri command names", () => {
    const backend = read("../backend/appRuntime.ts");
    for (const command of [
      '"list_watchlist"',
      '"add_watchlist_entry"',
      '"set_watchlist_priority"',
      '"move_watchlist_entry"',
      '"set_watchlist_watched"',
      '"remove_watchlist_entry"',
    ]) {
      expect(backend).toContain(command);
    }
    const rust = read("../../src-tauri/src/lib.rs");
    for (const command of [
      "list_watchlist,",
      "add_watchlist_entry,",
      "set_watchlist_priority,",
      "move_watchlist_entry,",
      "set_watchlist_watched,",
      "remove_watchlist_entry,",
    ]) {
      expect(rust).toContain(command);
    }
  });
});

/**
 * MP-066 — TMDB's required sentence must appear wherever its data is shown.
 *
 * The search box in the add-a-film dialog shows TMDB results, and the home wall
 * shows its trending titles and art. Before this, only the wall carried any
 * attribution, and it did not use the wording TMDB asks for.
 */
describe("MP-066 — TMDB attribution", () => {
  const SENTENCE = "This product uses the TMDB API but is not endorsed or certified by";

  it("the watchlist search shows the required sentence with its results", () => {
    const source = read("./WatchlistView.tsx");
    expect(source).toContain("tmdb-attribution");
    expect(source).toContain(SENTENCE);
    // It must sit inside the branch that has results, not on the empty search.
    const results = source.indexOf("suggestions.length > 0");
    expect(results).toBeGreaterThan(-1);
    expect(source.indexOf("watchlist-tmdb-attribution")).toBeGreaterThan(results);
  });

  it("the home wall uses the same sentence when TMDB data is showing", () => {
    const source = read("../components/mp/MovieCarouselHero.tsx");
    expect(source).toContain(SENTENCE);
    expect(source).toContain("hero-tmdb-attribution");
  });

  it("negative control: the old informal wording is gone", () => {
    const source = read("../components/mp/MovieCarouselHero.tsx");
    expect(source.includes("Now-trending titles &amp; art from")).toBe(false);
  });
});

/**
 * M19A — "Schedule" on a shared watchlist entry must schedule THAT movie.
 *
 * M9B shipped the button and the shell discarded the entry it passed, so the
 * form opened on the active party's film (or an empty picker) and the user
 * scheduled a different movie than the one they tapped.
 */
describe("M19A — a watchlist entry pre-fills the schedule form", () => {
  it("the shell carries the tapped entry into the schedule form", () => {
    const shell = read("../components/AppShell.tsx");
    expect(shell).toContain("const [schedulePrefill, setSchedulePrefill] = useState<{");
    expect(shell).toContain("onSchedule={(entry, localFile) => {");
    expect(shell).toContain('goSchedule({ref:localFile??"",label:entry.title});');
    expect(shell).toContain("initialMedia={schedulePrefill}");
    // The plain "Schedule" button still opens an empty form, not a stale pick.
    expect(shell).toContain("onOpenSchedule={() => {");
    expect(shell).toContain("setSchedulePrefill(prefill);");
  });

  it("the form prefers the watchlist pick over the active party's movie", () => {
    const view = read("./ScheduleView.tsx");
    expect(view).toContain("initialMedia?: { ref: string; label: string } | null;");
    const picked = view.indexOf("pickedPath != null");
    const watchlist = view.indexOf("initialMedia != null");
    const party = view.indexOf("activeMedia != null");
    expect(picked).toBeGreaterThan(-1);
    // An explicit file pick still wins, but the watchlist entry beats the party.
    expect(picked).toBeLessThan(watchlist);
    expect(watchlist).toBeLessThan(party);
  });
});

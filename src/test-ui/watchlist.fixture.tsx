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
import type { WatchlistEntry, WatchlistInput } from "../backend/appRuntime";
import "../styles.css";

mockWindows("main");
// Owned deferred metadata fixture only. No real token or network is used.
const gControlled = new URLSearchParams(location.search).has("m41g");
const gRequests = new Map<string,(value: Response)=>void>();
const gResolved:string[]=[];
let gNotify:()=>void=()=>{};
let gMount:()=>void=()=>{};
let gLast:WatchlistInput|null=null;
let gRefuseMutation=false;
let gRefuseRead=false;
let gHeldRead:((entries:WatchlistEntry[])=>void)|null=null;
let gDelayRead=false;
let heldRows:WatchlistEntry[]=[];
if(gControlled){
  localStorage.setItem("mp_tmdb_token","synthetic-fixture-only");
  window.fetch=(input)=>{
    const raw=typeof input==="string"?input:input instanceof Request?input.url:input.href;
    const query=new URL(raw).searchParams.get("query")??"";
    return new Promise<Response>(resolve=>gRequests.set(query,resolve));
  };
  Object.assign(window,{gWatchlist:{
    requested:(query:string)=>gRequests.has(query),
    resolved:gResolved,
    last:()=>gLast,
    remote:(title:string)=>{const base=entries[0];if(!base)throw Error("fixture missing base");entries=[{...base,entryId:"peer-"+title,title,priority:500,updatedAtMs:Date.now()},...entries];gNotify();},
    failMutation:()=>{gRefuseMutation=true;},
    failRead:()=>{gRefuseRead=true;gNotify();},
    refresh:()=>{gNotify();},
    remount:()=>{gMount();},
    delayRead:()=>{gDelayRead=true;gNotify();},
    readHeld:()=>gHeldRead!==null,
    releaseRead:()=>{gHeldRead?.(heldRows);gHeldRead=null;},
    overflow:()=>{const base=entries[0];if(!base)throw Error("fixture missing base");entries=Array.from({length:201},(_,i)=>({...base,entryId:"full-"+String(i),title:"Fixture movie "+String(i),priority:300-i,watched:false}));gNotify();},
    complete:(query:string,title:string,ok=true)=>{
      const resolve=gRequests.get(query);
      if(!resolve)throw Error("missing owned deferred query");
      gRequests.delete(query);gResolved.push(query);
      resolve(new Response(JSON.stringify({results:[{id:9000+gResolved.length,title,release_date:"2001-01-01",poster_path:null}]}),{status:ok?200:503}));
    },
  }});
}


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
  return entries.filter((entry) => !entry.deleted).sort((a,b) =>
    b.priority-a.priority || a.createdAtMs-b.createdAtMs || (a.entryId < b.entryId ? -1 : a.entryId > b.entryId ? 1 : 0));
}

function stamp(entry: WatchlistEntry): WatchlistEntry {
  return { ...entry, updatedAtMs: Date.now(), updatedByDeviceId: "device-a" };
}

mockIPC((command, payload) => {
  switch (command) {
    case "list_watchlist": {
      if(gControlled&&gRefuseRead){gRefuseRead=false;return Promise.reject(new Error("MP-STORE-001 synthetic refusal"));}
      if(gControlled&&gDelayRead){
        gDelayRead=false;heldRows=[...live()];
        return new Promise<WatchlistEntry[]>(resolve=>{gHeldRead=resolve;});
      }
      return [...live()];
    }
    case "add_watchlist_entry": {
      const input = (payload as { input: WatchlistInput }).input;
      if(gControlled){gLast=input;if(gRefuseMutation){gRefuseMutation=false;return Promise.reject(new Error("MP-STORE-001 synthetic refusal"));}}
      const created: WatchlistEntry = {
        entryId: `new-${String(Date.now())}`,
        title: input.title,
        year: input.year,
        tmdbId: input.tmdbId,
        posterPath: input.posterPath,
        sourceKind: input.sourceKind,
        mediaId: input.mediaId,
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
    case "move_watchlist_proposed_entry": {
      const {scope} = payload as {scope: import("../backend/appRuntime").VisibleWatchlistMove};
      const list=live();
      const proposed=list.slice(0,200).filter(row=>!row.watched);
      const source=proposed.findIndex(row=>row.entryId===scope.entry.entryId);
      const neighbor=proposed[source+scope.delta];
      if(source<0 || ![-1,1].includes(scope.delta) || !neighbor ||
        JSON.stringify(proposed[source])!==JSON.stringify(scope.entry) ||
        JSON.stringify(neighbor)!==JSON.stringify(scope.neighbor)) return Promise.reject(new Error("MP-WATCH-012 fixture stale"));
      const a=list.findIndex(r=>r.entryId===scope.entry.entryId),b=list.findIndex(r=>r.entryId===scope.neighbor.entryId);
      const sourceRow=list[a],neighborRow=list[b];
      if(!sourceRow||!neighborRow)return Promise.reject(new Error("MP-WATCH-012 fixture stale"));
      list[a]=neighborRow;list[b]=sourceRow;
      const ranks=new Map(list.map((row,index)=>[row.entryId,list.length-index]));
      entries=entries.map(row=>{
        const priority=ranks.get(row.entryId);
        return priority!==undefined&&priority!==row.priority?stamp({...row,priority}):row;
      });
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
    case "pick_watchlist_file":
      return {choiceId:"synthetic-local-choice",basename:"dune-part-two.mkv"};
    case "resolve_watchlist_file":
      return null;
    default:
      return null;
  }
});

function Fixture(): JSX.Element {
  const [note, setNote] = useState("");
  const [revision,setRevision]=useState(1);
  const [visible,setVisible]=useState(true);
  gNotify=()=>{setRevision(n=>n+1);};
  gMount=()=>{setVisible(true);};
  return (
    <div>
      {visible&&<WatchlistView
        liveRevision={revision}
        onBack={() => {
          setNote("back");if(gControlled)setVisible(false);
        }}
        onSchedule={(entry) => {
          setNote(`schedule:${entry.entryId}`);
        }}
      />}
      <output data-testid="fixture-note" className="sr-only">
        {note}
      </output>
    </div>
  );
}

const root = document.getElementById("root");
if (root) createRoot(root).render(<MotionProvider><Fixture /></MotionProvider>);

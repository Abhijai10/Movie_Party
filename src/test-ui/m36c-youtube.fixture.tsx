import { StrictMode, useState } from "react";
import { createRoot } from "react-dom/client";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { YoutubeRuntime } from "../youtube/YoutubeRuntime";
import { YoutubePanel } from "../youtube/YoutubePanel";
import type { AppSnapshot } from "../backend/appRuntime";
import { providerRoomSnapshot } from "./room-fixture-state";
let s: AppSnapshot = {
  ...structuredClone(providerRoomSnapshot),
  room: { ...providerRoomSnapshot.room, role: "HOST" },
  youtube: {
    enabled: true,
    chosen: true,
    lease: null,
    command: null,
    metadata: null,
    error: null,
    canOpenManagedFallback: false,
    managedFallback: false,
    previewVideoId: "abcdefghijk",
  },
};
const youtube = () => {
  if (!s.youtube) throw Error("Missing fixture player");
  return s.youtube;
};
let reject = true,
  attaches = 0,
  detaches = 0,
  launch = 0;
mockWindows("main");
mockIPC((name, args) => {
  if (name === "youtube_attach") {
    attaches++;
    return {
      lease: "owned",
      url: location.origin + "/src/test-ui/m36c-empty.html",
      origin: location.origin,
    };
  }
  if (name === "youtube_detach") {
    detaches++;
    return;
  }
  if (name === "open_managed_youtube_fallback") {
    const scope = (args as { scope: { selection?: unknown; expectedLease: string } }).scope;
    if (!scope.selection || scope.expectedLease !== "owned") throw Error("Wrong owner");
    launch++;
    if (reject) {
      reject = false;
      throw Error("Controlled launcher failure");
    }
    return (s = {
      ...s,
      youtube: {
        ...youtube(),
        enabled: false,
        lease: null,
        managedFallback: true,
        canOpenManagedFallback: false,
      },
    });
  }
  return s;
});
function Fixture() {
  const [snap, set] = useState(s);
  return (
    <>
      <button
        id="fullscreen"
        onClick={() => {
          void document.documentElement.requestFullscreen();
        }}
      >
        Fullscreen
      </button>
      <button
        id="windowed"
        onClick={() => {
          void document.exitFullscreen();
        }}
      >
        Windowed
      </button>
      <button
        id="promote"
        onClick={() => {
          s = {
            ...s,
            youtube: {
              ...youtube(),
              lease: "owned",
              previewVideoId: undefined,
              error: 5,
              canOpenManagedFallback: true,
            },
          };
          set(s);
        }}
      >
        Promote same observed video
      </button>
      <button
        id="stats"
        onClick={(e) => {
          e.currentTarget.textContent = JSON.stringify({ attaches, detaches, launch });
        }}
      >
        stats
      </button>
      <div data-youtube-slot style={{ width: 330, height: 230 }} />
      <YoutubePanel snapshot={snap} onSnapshot={set} />
      <YoutubeRuntime snapshot={snap} onSnapshot={set} allowAutomatic={false} />
    </>
  );
}
const root = document.getElementById("root");
if (!root) throw Error("Missing fixture root");
createRoot(root).render(
  <StrictMode>
    <Fixture />
  </StrictMode>,
);

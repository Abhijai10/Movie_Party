// Test-only fixture for the M11A provider-browser check. Never imported by the app.
//
// The production WebView loads src/youtube/bridge.html from a null origin and
// reads its postMessage reports. A sandboxed frame gives that same null origin
// here, so the real bridge script runs unmodified and its reports pass through
// the same acceptsMessage guard the app uses. This host's browser cannot reach
// youtube.com, so the report carries error 1001 and no metadata; the page
// renders both fields from the real report rather than faking a pass.
import { acceptsMessage, type PlayerEvent } from "../youtube/types";

const LEASE = "m11a-live-harness";
const FRAME_HASH = "#video=M7lc1UVf-VE&lease=m11a-live-harness&parent=null";

const frame = document.getElementById("bridge");
if (!(frame instanceof HTMLIFrameElement))
  throw new Error("m11a harness: no #bridge frame");
const statusEl = document.getElementById("harness-status");
const logEl = document.getElementById("harness-log");
if (!(statusEl instanceof HTMLElement) || !(logEl instanceof HTMLElement))
  throw new Error("m11a harness: missing status or log element");
const status: HTMLElement = statusEl;
const log: HTMLElement = logEl;

let lastSeq = 0;
let reports = 0;
let firstAtMs: number | null = null;

function render(event: MessageEvent<PlayerEvent>): void {
  reports += 1;
  if (firstAtMs === null) {
    firstAtMs = Math.round(performance.now());
    status.textContent =
      `First report accepted after ${String(firstAtMs)} ms from a null-origin frame. ` +
      "Bridge reports are live below.";
  }
  const meta = event.data.metadata;
  const metadata = meta
    ? `metadata: "${meta.title}" by ${meta.channel}`
    : "metadata: unavailable (oEmbed did not answer from this host)";
  const line =
    `report ${String(event.data.seq)} | ${metadata} | error: ` +
    `${event.data.error === undefined ? "none" : String(event.data.error)} | ` +
    `position: ${String(event.data.player.position_ms)}ms of ${String(event.data.player.duration_ms)}ms | ` +
    `paused: ${String(event.data.player.paused)}`;
  log.textContent = (line + "\n" + log.textContent).split("\n").slice(0, 12).join("\n");
}

window.addEventListener("message", (event) => {
  if (acceptsMessage(event, frame.contentWindow, "null", LEASE, lastSeq)) {
    lastSeq = event.data.seq;
    render(event);
    return;
  }
  const value: unknown = event.data;
  if (
    typeof value === "object" &&
    value !== null &&
    (value as Partial<PlayerEvent>).type === "movieparty-youtube"
  ) {
    // A bridge report the app's guard would drop is still visible: it shows
    // the frame reached the parent but failed the contract, which the check
    // must see rather than a silent timeout.
    status.textContent = `Report ${String(reports + 1)} arrived but the app's guard rejected it.`;
  }
});

// The frame is sandboxed without allow-same-origin, so the bridge sees the
// null origin exactly as it does inside the desktop WebView.
frame.src = `/src/youtube/bridge.html${FRAME_HASH}`;

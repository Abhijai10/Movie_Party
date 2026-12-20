// Popup: the only place the companion becomes active, so every read follows a
// deliberate click by the person who owns the browser.

const panels = {
  needsPairing: document.getElementById("needs-pairing"),
  ready: document.getElementById("ready"),
  active: document.getElementById("active"),
  error: document.getElementById("error"),
};

const CAPABILITY_LABELS = {
  identify_tab: "Recognise the tab you chose",
  report_content: "Report the selected title",
  report_playback: "Report playback position",
  request_navigation: "Open a title you approve",
  control_playback: "Play, pause or seek",
};

import { isProviderUrl } from "./core/permissions.js";

const api = globalThis.browser ?? globalThis.chrome;
let selectedSite = null;
let sitePermission = false;

async function prepareSitePermission() {
  selectedSite = null;
  sitePermission = false;
  try {
    const [tab] = await api.tabs.query({ active: true, currentWindow: true });
    if (!isProviderUrl(tab?.url)) return;
    selectedSite = { origins: [new URL(tab.url).origin + "/*"] };
    if (api.permissions?.contains) sitePermission = await api.permissions.contains(selectedSite);
  } catch {
    // Browser-specific site controls may be necessary; authorizing stays explicit.
  }
}

const noWorker = { ok: false, guidance: "The companion could not reach Movie Party. Try again." };

async function ask(type, extra = {}) {
  try {
    return (await api.runtime.sendMessage({ type, ...extra })) ?? noWorker;
  } catch {
    return noWorker;
  }
}

function action(id, run) {
  const button = document.getElementById(id);
  button.addEventListener("click", async () => {
    if (button.disabled) return;
    button.disabled = true;
    try {
      await run();
    } catch {
      show("ERROR", noWorker);
    } finally {
      button.disabled = false;
    }
  });
}

function start() {
  action("pair", async () => {
    const code = document.getElementById("code").value.trim().toUpperCase();
    const reply = await ask("PAIR", { code });
    show(reply.ok ? "READY" : "ERROR", reply);
  });

  action("use-tab", async () => {
    try {
      if (!selectedSite) {
        show("ERROR", { guidance: "Open the provider title tab before choosing it." });
        return;
      }
      // The site's own permission prompt still follows the user click.
      if (api.permissions?.request && !sitePermission
          && !(await api.permissions.request(selectedSite))) {
        show("ERROR", { guidance: "Site access was not granted. Enable it for this provider in your browser’s extension settings and try again." });
        return;
      }
    } catch {
      show("ERROR", { guidance: "Allow this provider in your browser’s extension site settings, then try again." });
      return;
    }
    sitePermission = true;
    const reply = await ask("USE_ACTIVE_TAB");
    show(reply.ok ? "ACTIVE" : "ERROR", reply);
  });

  const stepBack = async () => {
    const reply = await ask("BACK");
    if (reply.ok) await refresh();
    else show("ERROR", reply);
  };
  action("again", stepBack);
  action("retry", stepBack);

  action("update", async () => {
    const reply = await ask("REPORT_CONTENT");
    const note = document.getElementById("update-note");
    note.hidden = false;
    note.textContent = reply.ok
      ? "Movie Party has the latest position for this tab."
      : (reply.guidance ?? "Movie Party could not read this tab just now.");
  });

  action("disconnect", async () => {
    const reply = await ask("DISCONNECT");
    show(reply.ok ? "OFF" : "ERROR", reply);
  });

  void refresh();
}

// Opened as a plain file instead of from the browser's extensions page there is
// no messaging API. Saying so beats throwing before anything renders, which is
// what a person would otherwise see as a blank panel.
if (!api?.runtime?.sendMessage) {
  show("ERROR", {
    guidance: "Open this from your browser's extensions page. It is the companion popup, not a website.",
  });
} else {
  start();
}

function show(phase, payload = {}) {
  for (const panel of Object.values(panels)) panel.hidden = true;
  if (phase === "OFF" || phase === "NEEDS_PAIRING") panels.needsPairing.hidden = false;
  else if (phase === "READY") panels.ready.hidden = false;
  else if (phase === "ACTIVE") panels.active.hidden = false;
  else panels.error.hidden = false;

  if (phase === "ERROR") {
    document.getElementById("error-note").textContent =
      payload.guidance ?? "The companion could not continue.";
  }
  if (phase === "ACTIVE") {
    const granted = new Set(payload.granted ?? []);
    const list = document.getElementById("capabilities");
    list.replaceChildren(
      ...Object.entries(CAPABILITY_LABELS).map(([name, label]) => {
        const item = document.createElement("li");
        const on = granted.has(name);
        if (!on) item.className = "off";
        const text = document.createElement("span");
        text.textContent = label;
        const state = document.createElement("span");
        state.textContent = on ? "allowed" : "off";
        item.append(text, state);
        return item;
      }),
    );
    document.getElementById("active-note").textContent = `Using: ${payload.host ?? "provider tab"}`;
    // What the page last said, and the one thing that needs the user: a browser
    // that refused an automatic play waits for a click in the tab itself.
    const live = document.getElementById("live-note");
    const media = payload.media;
    const clock = (ms) => {
      const total = Math.max(0, Math.round(ms / 1000));
      const minutes = Math.floor(total / 60);
      const seconds = String(total % 60).padStart(2, "0");
      return `${minutes}:${seconds}`;
    };
    const lines = [];
    if (media) {
      lines.push(
        `${media.paused ? "Paused" : "Playing"} at ${clock(media.positionMs)}` +
          (media.durationMs > 0 ? ` of ${clock(media.durationMs)}` : "") +
          (media.bufferMs > 0 ? `, ${clock(media.bufferMs)} buffered ahead` : ""),
      );
      if (payload.fullscreen) lines.push("The tab is in fullscreen.");
      if (payload.pictureInPicture) lines.push("The tab is in picture-in-picture.");
      if (payload.mediaCount > 1) lines.push(`${payload.mediaCount} players on the page; Movie Party will not control this tab.`);
    }
    if (payload.lastCommandError === "Blocked") {
      lines.push("The browser blocked automatic play. Press play in the tab once and it will follow again.");
    } else if (payload.lastCommandError === "Unsupported") {
      lines.push("This page does not accept playback commands; use the tab's own controls.");
    } else if (payload.lastCommandError === "NoMedia") {
      lines.push("No player on this tab yet. Start the title and it will be picked up.");
    }
    live.textContent = lines.join(" ");
    live.hidden = lines.length === 0;
  }
}

async function refresh() {
  await prepareSitePermission();
  const status = await ask("STATUS");
  if (!status.ok) {
    show("ERROR", status);
    return;
  }
  if (status.phase === "READY" || status.phase === "ACTIVE") {
    const begun = await ask("BEGIN");
    if (!begun.ok) {
      show("ERROR", begun);
      return;
    }
    const payload = { ...status, ...begun };
    if (payload.phase === "ACTIVE") {
      const live = await ask("SESSION_STATUS");
      if (!live.ok) {
        show("ERROR", live);
        return;
      }
      Object.assign(payload, live);
    }
    show(payload.phase, payload);
    return;
  }
  show(status.phase, status);
}

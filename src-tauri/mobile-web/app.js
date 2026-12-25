/* Movie Party phone remote.
 *
 * The desktop is the authority. This page holds a bearer token, polls the
 * desktop's state, posts commands, and renders whatever comes back. It keeps no
 * room state of its own, so closing the laptop lid shows "the desktop went
 * quiet" instead of a stale screen pretending the film is still playing.
 */
(function () {
  "use strict";

  var STORAGE_KEY = "movieparty.remote.v1";
  var THEME_KEY = "movieparty.remote.theme";
  var theme = "dark";
  var booted = false;
  var pairingInFlight = false;
  var POLL_MS = 2500;
  var REQUEST_TIMEOUT_MS = 8000;
  var PROTOCOL_VERSION = 2;
  var MAX_PENDING = 32;

  /** Unique per command attempt, reused by the one retry of a lost response. */
  var requestCounter = 0;
  var requestTab = Math.random().toString(36).slice(2, 11);
  function nextRequestId() {
    requestCounter += 1;
    return "cmd-" + Date.now().toString(36) + "-" + requestTab + "-" + requestCounter.toString(36);
  }

  var state = {
    token: null,
    deviceId: null,
    deviceName: "",
    view: null,
    live: false,
    instance: null,
    instanceSeq: 0,
    retiredInstances: new Set(),
    draftRevision: 0,
    chatSignature: "",
    timer: null,
    busy: false,
    // Every pairing/unpair begins a new epoch, so a response that belonged to
    // the previous session is dropped instead of re-showing a revoked room.
    epoch: 0,
    // The server stamps every projection; an older projection never replaces a
    // newer one, whichever response arrives last (MP-101).
    viewAt: 0,
    // A poll speaks for the moment it started. pollSeq counts starts and
    // settledSeq records the highest start number a live view has overtaken, so
    // a slow failure cannot blank a view that arrived after it began (MP-113).
    pollSeq: 0,
    settledSeq: 0,
    // Commands are serialized, not dropped: a pause queued behind a chat still
    // reaches the desktop.
    queue: Promise.resolve(),
    pending: new Map(),
    uncertain: new Map(),
  };

  function el(id) {
    return document.getElementById(id);
  }

  function text(id, value) {
    var node = el(id);
    if (node) node.textContent = value;
  }

  function setHidden(id, hidden) {
    var node = el(id);
    if (node) node.hidden = hidden;
  }

  function applyTheme(next) {
    theme = next === "light" ? "light" : "dark";
    if (document.documentElement) document.documentElement.setAttribute("data-theme", theme);
    var toggle = el("theme-toggle");
    if (toggle) toggle.setAttribute("aria-pressed", String(theme === "light"));
    try { window.localStorage.setItem(THEME_KEY, theme); } catch { /* session-only choice */ }
  }

  function loadCredential() {
    try {
      var raw = window.localStorage.getItem(STORAGE_KEY);
      if (!raw) return;
      var saved = JSON.parse(raw);
      if (saved && typeof saved.token === "string" && saved.token) {
        state.token = saved.token;
        state.deviceId = saved.deviceId || null;
        state.deviceName = saved.deviceName || "";
      }
    } catch {
      try { window.localStorage.removeItem(STORAGE_KEY); } catch { /* storage unavailable */ }
    }
  }

  function clearRoomContent(all) {
    state.draftRevision += 1;
    state.chatSignature = "";
    var draft = el("chat-text");
    if (draft) draft.value = "";
    var code = el("pair-code");
    if (code && all) code.value = "";
    var name = el("pair-name");
    if (name && all) name.value = "";
    ["chat", "people", "reactions", "schedule-plans", "schedule-note"].forEach(function (id) {
      text(id, "");
    });
    if (all) {
      ["watchlist", "watchlist-count", "room-state", "room-title", "room-role",
        "people-count", "playback-readout", "readonly-note"].forEach(function (id) {
        text(id, "");
      });
      var fill = el("progress-fill");
      if (fill) fill.style.width = "0%";
    }
    noticeFromCommand("");
    text("desktop-notice", "");
    setHidden("desktop-notice", true);
  }

  function resetSession() {
    state.epoch += 1;
    state.viewAt = 0;
    state.view = null;
    state.live = false;
    state.instance = null;
    state.instanceSeq = 0;
    state.retiredInstances.clear();
    state.pending.clear();
    state.uncertain.clear();
    state.queue = Promise.resolve();
    state.busy = false;
    setBusy(false);
    clearRoomContent(true);
  }

  function saveCredential(payload) {
    resetSession();
    state.token = payload.token;
    state.deviceId = payload.deviceId;
    state.deviceName = payload.deviceName || "";
    try {
      window.localStorage.setItem(
        STORAGE_KEY,
        JSON.stringify({
          token: payload.token,
          deviceId: payload.deviceId,
          deviceName: payload.deviceName || "",
        }),
      );
    } catch {
      /* Private mode can refuse storage; the session still works until reload. */
    }
  }

  function forgetCredential() {
    resetSession();
    state.token = null;
    state.deviceId = null;
    state.deviceName = "";
    try {
      window.localStorage.removeItem(STORAGE_KEY);
    } catch {
      /* nothing to clear */
    }
  }

  async function api(path, options) {
    options = options || {};
    var headers = { "Content-Type": "application/json" };
    if (state.token) headers.Authorization = "Bearer " + state.token;
    var controller = typeof AbortController === "function" ? new AbortController() : null;
    var timer = controller
      ? window.setTimeout(function () {
          controller.abort();
        }, REQUEST_TIMEOUT_MS)
      : null;
    try {
      var response = await fetch(path, {
        method: options.method || "GET",
        headers: headers,
        body: options.body ? JSON.stringify(options.body) : undefined,
        cache: "no-store",
        credentials: "omit",
        signal: controller ? controller.signal : undefined,
      });
      var payload = null;
      try {
        payload = await response.json();
      } catch {
        payload = null;
      }
      return { status: response.status, payload: payload };
    } finally {
      if (timer) window.clearTimeout(timer);
    }
  }

  function formatTime(ms) {
    if (typeof ms !== "number" || !isFinite(ms) || ms < 0) return "0:00";
    var total = Math.floor(ms / 1000);
    var hours = Math.floor(total / 3600);
    var minutes = Math.floor((total % 3600) / 60);
    var seconds = total % 60;
    var pad = function (value) {
      return value < 10 ? "0" + value : String(value);
    };
    if (hours > 0) return hours + ":" + pad(minutes) + ":" + pad(seconds);
    return minutes + ":" + pad(seconds);
  }

  // One normalized v2 projection, from the desktop's actual locked state.
  // Old/malformed projections cannot grant even an apparently enabled control.
  function validView(view, deviceId) {
    var p = view && view.projection;
    return !!(view && view.protocolVersion === PROTOCOL_VERSION && p &&
      typeof p.instance === "string" && p.instance.length > 0 && p.instance.length <= 128 &&
      Number.isSafeInteger(p.revision) && p.revision > 0 &&
      Number.isSafeInteger(p.grantEpoch) && p.grantEpoch >= 0 &&
      Number.isSafeInteger(p.roomGeneration) && p.roomGeneration >= 0 &&
      Number.isSafeInteger(p.issuedAtMs) && p.issuedAtMs >= 0 &&
      typeof p.source === "string" && /^[0-9a-f]{64}$/.test(p.source) &&
      view.device && view.device.id === deviceId && Array.isArray(view.device.capabilities) &&
      view.room && typeof view.room.active === "boolean" && typeof view.room.state === "string" &&
      (view.room.role === "host" || view.room.role === "guest") &&
      view.playback && typeof view.playback.state === "string" && typeof view.playback.transportAvailable === "boolean" && Array.isArray(view.actions));
  }

  function transportAction(action) {
    return action === "play" || action === "pause" || action === "seek";
  }

  function scopeFor(action, view) {
    if (!view) return null;
    var p = view.projection;
    return {
      instance: p.instance,
      grantEpoch: p.grantEpoch,
      roomGeneration: action === "watchlist.watched" ? null : p.roomGeneration,
      roomRole: action === "watchlist.watched" ? null : view.room.role,
      source: transportAction(action) ? p.source : null,
      issuedAtMs: p.issuedAtMs,
    };
  }

  function sameScope(a, b, exact) {
    return !!(a && b && a.instance === b.instance && a.grantEpoch === b.grantEpoch &&
      a.roomGeneration === b.roomGeneration && a.roomRole === b.roomRole && a.source === b.source &&
      (!exact || a.issuedAtMs === b.issuedAtMs));
  }

  function currentIntent(intent) {
    return intent.token === state.token && intent.epoch === state.epoch &&
      sameScope(intent.body.scope, scopeFor(intent.body.action, state.view), false);
  }

  function toggleAction() {
    return state.view && state.view.room.state === "playing" ? "pause" : "play";
  }

  function can(capability) {
    var device = state.view && state.view.device;
    return !!(device && device.capabilities.indexOf(capability) !== -1);
  }

  function canAction(action) {
    var view = state.view;
    if (!state.live || !view || view.actions.indexOf(action) === -1) return false;
    if (!transportAction(action)) return true;
    var room = view.room;
    if (!room.active || !view.playback.transportAvailable || !can("controlPlayback") ||
      (room.hostOnlyControls && room.role !== "host") ||
      ["playing", "paused", "ready"].indexOf(view.playback.state) === -1) return false;
    if (action === "pause") return room.state === "playing";
    if (action === "play") return room.state === "paused" || room.state === "readycheck";
    return room.state === "playing" || room.state === "paused";
  }

  /** One line that says what the authoritative room is doing. */
  function describePlayback(playback, room) {
    if (!playback || !room || !room.active) {
      if (room && room.state === "ended") return "Finished";
      if (room && room.state === "error") return "Playback unavailable";
      return "No film loaded";
    }
    if (playback.error || playback.state === "error") {
      return "Playback unavailable. Check the desktop.";
    }
    var position = playback.positionMs || 0;
    var duration = playback.durationMs || 0;
    var where = duration > 0 ? formatTime(position) + " / " + formatTime(duration) : formatTime(position);
    var labels = { playing: "Playing", paused: "Paused", pausing: "Pausing", buffering: "Buffering",
      seeking: "Seeking", reconnecting: "Reconnecting", readycheck: "Ready",
      preparing: "Preparing", lobby: "Waiting for the film", waitingforguest: "Waiting for a guest",
      created: "Waiting for the film", ended: "Finished", error: "Playback unavailable" };
    var label = labels[room.state] || "Playback unavailable";
    if (playback.state === "unknown") label = "Playback unavailable";
    return duration || position ? label + " · " + where : label;
  }

  function roomEybrow(room) {
    if (!room || !room.active) {
      if (room && room.state === "ended") return "PARTY ENDED";
      if (room && room.state === "error") return "PLAYBACK ERROR";
      return "NO PARTY OPEN";
    }
    if (room.state === "lobby" || room.state === "waitingforguest") return "IN THE LOBBY";
    if (room.state === "readycheck") return "READY CHECK";
    return String(room.state || "").replace(/_/g, " ").toUpperCase();
  }

  function setConnection(mode, label) {
    var bar = document.querySelector(".remote__bar");
    if (bar) bar.setAttribute("data-link", mode);
    text("connection", label);
  }

  function show(panel) {
    setHidden("pairing", panel !== "pairing");
    setHidden("room", panel !== "room");
    setHidden("offline", panel !== "offline");
  }

  function notice(message, tone) {
    var node = el("pair-notice");
    if (!node) return;
    node.textContent = message || "";
    if (tone) node.setAttribute("data-tone", tone);
    else node.removeAttribute("data-tone");
  }

  function renderPeople(participants) {
    var list = el("people");
    if (!list) return;
    list.textContent = "";
    text("people-count", String(participants.length));
    if (!participants.length) {
      var empty = document.createElement("li");
      empty.className = "people__empty";
      empty.textContent = "Nobody in the party yet.";
      list.appendChild(empty);
      return;
    }
    participants.forEach(function (person) {
      var row = document.createElement("li");
      row.className = "people__row";
      var dot = document.createElement("span");
      dot.className = "ready";
      dot.setAttribute("data-ready", person.ready ? "true" : "false");
      dot.setAttribute("aria-hidden", "true");
      var name = document.createElement("span");
      name.className = "people__name";
      name.textContent = person.name || "Guest";
      var role = document.createElement("span");
      role.className = "people__role";
      role.textContent = person.role || "";
      row.appendChild(dot);
      row.appendChild(name);
      row.appendChild(role);
      list.appendChild(row);
    });
  }

  function renderChat(messages) {
    var list = el("chat");
    if (!list) return;
    var signature = JSON.stringify(messages);
    if (signature === state.chatSignature) return;
    state.chatSignature = signature;
    var previousTop = list.scrollTop;
    var atEnd = list.scrollHeight - (list.clientHeight || 0) - previousTop < 32;
    list.textContent = "";
    if (!messages.length) {
      var empty = document.createElement("li");
      empty.className = "chat__empty";
      empty.textContent = "No messages yet.";
      list.appendChild(empty);
      return;
    }
    messages.slice(-30).forEach(function (message) {
      var row = document.createElement("li");
      row.className = "chat__row";
      var sender = document.createElement("span");
      sender.className = "chat__sender";
      sender.textContent = message.sender || "Guest";
      row.appendChild(sender);
      row.appendChild(document.createTextNode(message.body || ""));
      list.appendChild(row);
    });
    list.scrollTop = atEnd ? list.scrollHeight : previousTop;
  }

  function renderReactions(reactions, allowed) {
    var host = el("reactions");
    if (!host) return;
    host.textContent = "";
    var permitted = canAction("react");
    (allowed || []).forEach(function (reaction) {
      var button = document.createElement("button");
      button.type = "button";
      button.className = "reaction";
      button.textContent = reaction;
      button.setAttribute("aria-label", "Send reaction " + reaction);
      button.disabled = !permitted;
      button.addEventListener("click", function () {
        send("react", { text: reaction });
      });
      host.appendChild(button);
    });
    if (reactions && reactions.length) {
      var recent = reactions[reactions.length - 1];
      var note = document.createElement("p");
      note.className = "fineprint";
      note.textContent = (recent.sender || "Someone") + " sent " + recent.reaction;
      host.appendChild(note);
    }
  }

  function renderWatchlist(entries) {
    var list = el("watchlist");
    if (!list) return;
    list.textContent = "";
    text("watchlist-count", String(entries.length));
    if (!entries.length) {
      var empty = document.createElement("li");
      empty.className = "watchlist__empty";
      empty.textContent = "The shared watchlist is empty.";
      list.appendChild(empty);
      return;
    }
    var permitted = canAction("watchlist.watched");
    entries.slice(0, 20).forEach(function (entry) {
      var row = document.createElement("li");
      row.className = "watchlist__row";
      var title = document.createElement("span");
      title.className = "watchlist__title";
      title.textContent = entry.year ? entry.title + " (" + entry.year + ")" : entry.title;
      var mark = document.createElement("button");
      mark.type = "button";
      mark.className = "watchlist__button";
      mark.textContent = "Mark watched";
      mark.disabled = !permitted;
      mark.addEventListener("click", function () {
        send("watchlist.watched", { entryId: entry.entryId, watched: true });
      });
      row.appendChild(title);
      row.appendChild(mark);
      list.appendChild(row);
    });
  }

  function planTime(ms) {
    return new Date(ms).toLocaleString(undefined, { dateStyle: "medium", timeStyle: "short" });
  }

  function renderSchedule(view) {
    var list = el("schedule-plans");
    var note = el("schedule-note");
    if (!list || !note) return;
    list.innerHTML = "";
    note.hidden = true;
    note.textContent = "";

    var room = view.room || {};
    var schedules = view.schedules || [];
    var pending = view.pendingSchedule || null;
    var allowed = can("schedule");

    function actionButton(label, variant, action, extra) {
      var button = document.createElement("button");
      button.type = "button";
      button.className = "button button--quiet" + variant;
      button.textContent = label;
      button.disabled = !canAction(action);
      button.addEventListener("click", function () {
        if (!canAction(action)) return;
        send(action, extra);
      });
      return button;
    }

    function card(kicker, title, when, buttons) {
      var item = document.createElement("div");
      item.className = "plan";
      var head = document.createElement("p");
      head.className = "plan__kicker";
      head.textContent = kicker;
      var name = document.createElement("p");
      name.className = "plan__title";
      name.textContent = title || "A scheduled film";
      var at = document.createElement("p");
      at.className = "plan__when";
      at.textContent = when;
      item.appendChild(head);
      item.appendChild(name);
      item.appendChild(at);
      (buttons || []).forEach(function (button) {
        item.appendChild(button);
      });
      list.appendChild(item);
    }

    if (pending) {
      card("INVITATION", pending.title, planTime(pending.startsAtMs), [
        actionButton("Accept", " button--primary", "schedule.respond", {
          scheduleId: pending.scheduleId,
          scheduleRevision: pending.revision || 0,
          accepted: true,
        }),
        actionButton("Decline", " button--danger", "schedule.respond", {
          scheduleId: pending.scheduleId,
          scheduleRevision: pending.revision || 0,
          accepted: false,
        }),
      ]);
    }

    schedules.forEach(function (schedule) {
      var buttons = [];
      if (room.role === "host" && schedule.canCancel === true) {
        buttons.push(
          actionButton("Cancel", " button--danger", "schedule.cancel", {
            scheduleId: schedule.scheduleId,
          }),
        );
      }
      var status = { Planned:"PLANNED", WaitingForPeer:"WAITING FOR PEER", Accepted:"ACCEPTED", Transferring:"PRELOADING" }[schedule.status] || "SCHEDULED";
      card(status, schedule.title, planTime(schedule.startsAtMs), buttons);
    });

    if (!pending && !schedules.length) {
      note.hidden = false;
      note.textContent = "No planned watch. Plan one on the desktop.";
    } else if (!allowed) {
      note.hidden = false;
      note.textContent = "This phone can see the plan but cannot answer or cancel it.";
    } else if (room.role !== "host" && !pending) {
      note.hidden = false;
      note.textContent = "The host plans and cancels watches. Invitations appear here.";
    }
  }

  function renderRoom(view, seq) {
    if (!validView(view, state.deviceId)) return false;
    var p = view.projection;
    var previous = state.view && state.view.projection;
    seq = seq || ++state.pollSeq;
    if (state.instance === p.instance) {
      if (p.revision <= state.viewAt) return false;
    } else {
      if (state.retiredInstances.has(p.instance) || seq < state.instanceSeq) return false;
      if (state.instance) state.retiredInstances.add(state.instance);
      // Bound retired IDs; no more than a few requests can be in flight at
      // once, so an ID older than 32 instances cannot have a live reply.
      if (state.retiredInstances.size > 32) {
        state.retiredInstances.delete(state.retiredInstances.values().next().value);
      }
      state.instance = p.instance;
      state.instanceSeq = seq;
      state.viewAt = 0;
    }
    var wasLive = state.live;
    if (previous && (previous.instance !== p.instance ||
      previous.grantEpoch !== p.grantEpoch || previous.roomGeneration !== p.roomGeneration || state.view.room.role !== view.room.role)) {
      clearRoomContent(previous.instance !== p.instance || previous.grantEpoch !== p.grantEpoch);
    }
    if (previous && previous.source !== p.source) noticeFromCommand("");
    state.viewAt = p.revision;
    state.settledSeq = state.pollSeq;
    state.view = view;
    state.live = true;
    // Drop superseded local intents, including old source seeks. Global
    // Watchlist intents survive a room-only change, never an instance/grant.
    state.pending.forEach(function (intent, key) {
      if (!currentIntent(intent)) state.pending.delete(key);
    });
    state.uncertain.forEach(function (intent, key) {
      if (!currentIntent(intent)) state.uncertain.delete(key);
    });
    // A retired in-flight command may still be waiting on its socket. It
    // must not monopolize the new room's queue when no valid intent survives.
    if (!state.pending.size) {
      state.queue = Promise.resolve();
      state.busy = false;
      setBusy(false);
    }

    show("room");
    setConnection("live", "Live");

    var transport = el("transport");
    var playback = view.playback;
    var room = view.room;
    text("room-state", roomEybrow(room));
    text("room-title", room.active ? (room.role === "host" ? "Your party" : "You're in the party") : "No party open");
    text("room-role", room.role === "host" ? "Host" : "Guest");

    var play = el("toggle");
    var playing = toggleAction() === "pause";
    if (play) {
      play.setAttribute("aria-label", playing ? "Pause" : "Play");
      play.setAttribute("data-action", toggleAction());
      play.innerHTML = playing
        ? '<svg viewBox="0 0 24 24" aria-hidden="true" width="26" height="26"><path d="M8 5h3v14H8zM13 5h3v14h-3z" fill="currentColor"/></svg>'
        : '<svg viewBox="0 0 24 24" aria-hidden="true" width="26" height="26"><path d="M8 5l11 7-11 7z" fill="currentColor"/></svg>';
    }
    var control = canAction(toggleAction()) || canAction("seek");
    // Unsupported/manual/no-room routes expose no active transport.
    if (transport) transport.hidden = !room.active || !playback.transportAvailable ||
      ["unknown", "stopped", "ended", "error"].indexOf(playback.state) !== -1 ||
      ["playing", "paused", "readycheck", "seeking", "buffering", "reconnecting", "pausing"].indexOf(room.state) === -1;
    updateTransport();

    text("playback-readout", describePlayback(playback, room));
    text("desktop-notice", view.error ? "The desktop reported an error. Check the desktop for details." : "");
    setHidden("desktop-notice", !view.error);
    var fill = el("progress-fill");
    if (fill) {
      var duration = playback.durationMs || 0;
      var ratio = duration > 0 ? Math.min(1, (playback.positionMs || 0) / duration) : 0;
      fill.style.width = (ratio * 100).toFixed(1) + "%";
    }

    var readOnly = el("readonly-note");
    if (readOnly) {
      readOnly.hidden = control;
      readOnly.textContent = can("controlPlayback") && room.hostOnlyControls && room.role !== "host"
        ? "Only the host controls playback in this room."
        : !can("controlPlayback") ? "Playback permission is off for this phone. Change it on the laptop."
          : "Playback controls are not available in this room state or source.";
    }

    renderPeople(view.participants || []);
    renderChat(view.chat || []);
    renderReactions(view.reactions || [], view.allowedReactions || []);
    renderWatchlist(view.watchlist || []);
    renderSchedule(view);

    var chatForm = el("chat-form");
    if (chatForm) {
      var chatInput = el("chat-text");
      var chatSend = el("chat-send");
      var chatAllowed = canAction("chat");
      if (chatInput) {
        chatInput.disabled = !chatAllowed;
        chatInput.placeholder = chatAllowed ? "Say something" : "Chat is off for this phone";
      }
      if (chatSend) chatSend.disabled = !chatAllowed;
    }
    if (!wasLive) reconcileUncertain();
    return true;
  }

  function handleUnauthorized() {
    stopPolling();
    forgetCredential();
    state.view = null;
    setConnection("", "Unpaired");
    show("pairing");
    notice("This phone's access was removed on the desktop. Pair it again with a new code.");
  }

  function showOffline(reason) {
    state.live = false;
    updateTransport();
    setConnection("", "Offline");
    setHidden("room", true);
    setHidden("pairing", true);
    setHidden("offline", false);
    if (reason) text("offline-reason", reason);
  }

  async function refresh() {
    if (!state.token) {
      show("pairing");
      return;
    }
    var token = state.token;
    var epoch = state.epoch;
    var seq = ++state.pollSeq;
    try {
      var result = await api("/api/state");
      if (token !== state.token || epoch !== state.epoch) return;
      if (result.status === 401) {
        if (seq > state.settledSeq) handleUnauthorized();
        return;
      }
      if (result.status !== 200 || !result.payload || !validView(result.payload.state, state.deviceId)) {
        if (seq <= state.settledSeq) return;
        return showOffline(
          "The desktop answered with something this phone did not understand. Reload the phone page if the desktop was updated.",
        );
      }
      renderRoom(result.payload.state, seq);
    } catch {
      if (token !== state.token || epoch !== state.epoch) return;
      // This poll is only allowed to report a loss if nothing live has arrived
      // since it started; a newer view already superseded it.
      if (seq <= state.settledSeq) return;
      showOffline("Check that Movie Party is open on the desktop and that both devices are on your Tailscale network.");
    }
  }

  function playbackCommandPending() {
    for (var intent of state.pending.values()) {
      if (transportAction(intent.body.action) && currentIntent(intent)) return true;
    }
    return false;
  }

  function updateTransport() {
    var play = el("toggle");
    if (play) play.disabled = !canAction(toggleAction()) || playbackCommandPending();
    ["seek-back", "seek-forward"].forEach(function (id) {
      var node = el(id);
      if (node) node.disabled = !canAction("seek") || playbackCommandPending();
    });
  }

  function send(action, extra) {
    if (!state.token || !canAction(action)) return Promise.resolve(false);
    var transport = transportAction(action);
    if (transport && playbackCommandPending()) return Promise.resolve(false);
    var scope = scopeFor(action, state.view);
    var key = JSON.stringify([scope.instance, scope.grantEpoch, scope.roomGeneration,
      scope.roomRole, scope.source, action, extra || {}]);
    if (state.pending.has(key)) return state.pending.get(key).promise;
    if (state.pending.size >= MAX_PENDING || (state.uncertain.size >= MAX_PENDING && !state.uncertain.has(key))) {
      noticeFromCommand("Too many unconfirmed requests. Check the desktop before sending more.");
      return Promise.resolve(false);
    }
    var intent = state.uncertain.get(key);
    if (!intent) {
      // Immutable tap-time intent: not whichever room, source or action exists
      // when an earlier chat finishes or a network retry is dispatched.
      var body = { action: action, requestId: nextRequestId(), protocolVersion: PROTOCOL_VERSION, scope: scope };
      Object.keys(extra || {}).forEach(function (name) { body[name] = extra[name]; });
      intent = { body: body, token: state.token, epoch: state.epoch, key: key,
        draftRevision: state.draftRevision, reconnectTried: false };
    }
    return enqueue(intent);
  }

  function enqueue(intent) {
    var key = intent.key;
    if (state.pending.has(key)) return state.pending.get(key).promise;
    var command = state.queue.then(function () {
      if (!currentIntent(intent)) return false;
      // An offline queued tap remains uncertain until reconnect; it never
      // silently retargets or executes speculatively.
      if (!state.live) {
        intent.reconnectPending = true;
        state.uncertain.set(key, intent);
        return false;
      }
      return runCommand(intent);
    }).catch(function () { return false; }).finally(function () {
      if (state.pending.get(key) !== intent) return;
      state.pending.delete(key);
      updateTransport();
      if (state.live) reconcileUncertain();
    });
    intent.promise = command;
    state.pending.set(key, intent);
    state.queue = command;
    updateTransport();
    return command;
  }

  function reconcileUncertain() {
    // At most one automatic recovery attempt per intent after reconnect.
    state.uncertain.forEach(function (intent, key) {
      if (currentIntent(intent) && intent.reconnectPending && !intent.reconnectTried && !state.pending.has(key)) {
        intent.reconnectTried = true;
        intent.reconnectPending = false;
        enqueue(intent);
      }
    });
  }

  function receiptMatches(receipt, body) {
    return !!(receipt && receipt.protocolVersion === PROTOCOL_VERSION && receipt.accepted === true &&
      receipt.requestId === body.requestId && receipt.action === body.action &&
      sameScope(receipt.scope, body.scope, true));
  }

  function rememberUncertain(intent) {
    if (currentIntent(intent)) {
      state.uncertain.set(intent.key, intent);
      noticeFromCommand("The result could not be confirmed. Retry uses the same request; check the desktop before sending a new one.");
    }
  }

  async function runCommand(intent) {
    var body = intent.body;
    state.busy = true;
    setBusy(true);
    try {
      for (var attempt = 0; attempt < 2; attempt += 1) {
        if (!currentIntent(intent)) return false;
        var seq = ++state.pollSeq;
        var result;
        try {
          result = await api("/api/command", { method: "POST", body: body });
        } catch {
          // Timeout, abort or lost response may follow a committed effect.
          // Never manufacture a new ID or target, even on the next tap.
          continue;
        }
        if (!currentIntent(intent)) return false;
        if (result.status === 401) {
          if (seq > state.settledSeq) handleUnauthorized();
          return false;
        }
        if (result.status === 200 && result.payload && receiptMatches(result.payload.receipt, body)) {
          state.uncertain.delete(intent.key);
          if (validView(result.payload.state, state.deviceId)) renderRoom(result.payload.state, seq);
          else void refresh();
          // A receipt confirms the old intent, never a newer draft/room.
          if (!currentIntent(intent)) return false;
          var input = el("chat-text");
          if (body.action === "chat" && input && state.draftRevision === intent.draftRevision &&
              input.value.trim() === body.text) input.value = "";
          var guest = body.scope.roomRole === "guest";
          var success = { play: guest ? "Play request queued for the host." : "Play request accepted.",
            pause: guest ? "Pause request queued for the host." : "Pause request accepted.",
            seek: guest ? "Seek request queued for the host." : "Seek request accepted.",
            chat: "Message sent.", react: "Reaction sent." };
          noticeFromCommand(success[body.action] || "Request accepted.");
          return true;
        }
        // No 2xx status alone is a receipt (including truncated/missing JSON).
        if (result.status < 400) continue;
        if (result.status === 400 || result.status === 403) {
          state.uncertain.delete(intent.key);
          noticeFromCommand(result.status === 403 ? "The desktop changed this phone's access." : "The desktop refused that request.");
          if (result.status === 403) void refresh();
          return false;
        }
        // A runtime refusal may include an uncertain peer result, so an
        // explicit retry preserves its original ID as well.
        rememberUncertain(intent);
        return false;
      }
      intent.reconnectPending = true;
      rememberUncertain(intent);
      if (seq > state.settledSeq) {
        showOffline("The desktop did not confirm that request. Reconnect and check its result before sending a new one.");
      }
      return false;
    } finally {
      if (currentIntent(intent) && state.pending.get(intent.key) === intent) {
        state.busy = false;
        setBusy(false);
      }
    }
  }

  function noticeFromCommand(message) {
    var node = el("command-notice");
    if (!node) return;
    node.textContent = message;
    node.hidden = !message;
  }

  function setBusy(busy) {
    ["toggle", "seek-back", "seek-forward", "chat-send", "pair-submit", "refresh"].forEach(function (id) {
      var node = el(id);
      if (!node) return;
      if (busy) node.setAttribute("data-busy", "true");
      else node.removeAttribute("data-busy");
    });
  }

  function startPolling() {
    stopPolling();
    state.timer = window.setInterval(function () {
      if (document.visibilityState === "hidden") return;
      refresh();
    }, POLL_MS);
  }

  function stopPolling() {
    if (state.timer) {
      window.clearInterval(state.timer);
      state.timer = null;
    }
  }

  async function pair(code, name) {
    var digits = String(code || "").replace(/\D/g, "");
    if (digits.length !== 6) {
      notice("A pairing code is six digits.");
      return;
    }
    if (pairingInFlight) return;
    pairingInFlight = true;
    var epoch = state.epoch;
    var submit = el("pair-submit");
    if (submit) submit.disabled = true;
    setConnection("", "Pairing");
    notice("");
    try {
      var result = await api("/api/pair", {
        method: "POST",
        body: { code: digits, deviceName: name || "Phone" },
      });
      if (epoch !== state.epoch) return;
      if (result.status === 200 && result.payload && typeof result.payload.token === "string" &&
          result.payload.token && validView(result.payload.state, result.payload.deviceId)) {
        saveCredential(result.payload);
        renderRoom(result.payload.state);
        startPolling();
        notice("");
      } else {
        var message =
          (result.payload && result.payload.error && result.payload.error.message) ||
          "The desktop did not accept that code.";
        notice(message);
        setConnection("", "Unpaired");
      }
    } catch {
      if (epoch !== state.epoch) return;
      showOffline("The desktop did not answer. Check the address and that both devices are on your Tailscale network.");
      setConnection("", "Offline");
    } finally {
      pairingInFlight = false;
      if (submit) submit.disabled = false;
    }
  }

  function wire() {
    var themeToggle = el("theme-toggle");
    if (themeToggle) themeToggle.addEventListener("click", function () {
      applyTheme(theme === "dark" ? "light" : "dark");
    });
    var pairForm = el("pair-form");
    if (pairForm) {
      pairForm.addEventListener("submit", function (event) {
        event.preventDefault();
        pair(el("pair-code") ? el("pair-code").value : "", el("pair-name") ? el("pair-name").value : "");
      });
    }
    var codeInput = el("pair-code");
    if (codeInput) {
      codeInput.addEventListener("input", function () {
        var digits = codeInput.value.replace(/\D/g, "").slice(0, 6);
        codeInput.value = digits.length > 3 ? digits.slice(0, 3) + " " + digits.slice(3) : digits;
      });
    }
    var toggle = el("toggle");
    if (toggle) {
      toggle.addEventListener("click", function () {
        send(toggleAction());
      });
    }
    var back = el("seek-back");
    if (back) back.addEventListener("click", function () { send("seek", { deltaMs: -15000 }); });
    var forward = el("seek-forward");
    if (forward) forward.addEventListener("click", function () { send("seek", { deltaMs: 15000 }); });
    var chatInput = el("chat-text");
    if (chatInput) chatInput.addEventListener("input", function () { state.draftRevision += 1; });
    var chatForm = el("chat-form");
    if (chatForm) {
      chatForm.addEventListener("submit", function (event) {
        event.preventDefault();
        var input = el("chat-text");
        var body = input ? input.value.trim() : "";
        if (!body) return;
        send("chat", { text: body });
      });
    }
    var refreshButton = el("refresh");
    if (refreshButton) refreshButton.addEventListener("click", refresh);
    var retry = el("retry");
    if (retry) retry.addEventListener("click", refresh);
    var unpair = el("unpair");
    if (unpair) {
      unpair.addEventListener("click", function () {
        stopPolling();
        forgetCredential();
        state.view = null;
        setConnection("", "Unpaired");
        show("pairing");
        notice("This phone forgot the desktop. Remove it on the desktop too if you want its access gone.", "ok");
      });
    }
    document.addEventListener("visibilitychange", function () {
      if (document.visibilityState === "visible" && state.token) refresh();
    });
  }

  function boot() {
    if (booted) return;
    booted = true;
    var savedTheme = null;
    try { savedTheme = window.localStorage.getItem(THEME_KEY); } catch { /* use default */ }
    applyTheme(savedTheme);
    loadCredential();
    wire();
    if (state.token) {
      show("connecting");
      updateTransport();
      refresh();
      startPolling();
    } else {
      show("pairing");
      setConnection("", "Unpaired");
    }
  }

  window.MoviePartyRemote = {
    boot: boot,
    wire: wire,
    renderRoom: renderRoom,
    show: show,
    refresh: refresh,
    formatTime: formatTime,
    describePlayback: describePlayback,
    state: state,
  };

  if (!window.MOVIE_PARTY_REMOTE_FIXTURE) {
    if (document.readyState === "loading") {
      document.addEventListener("DOMContentLoaded", boot);
    } else {
      boot();
    }
  }
})();

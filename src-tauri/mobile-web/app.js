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

  function saveCredential(payload) {
    state.token = payload.token;
    state.deviceId = payload.deviceId;
    state.deviceName = payload.deviceName || "";
    state.epoch += 1;
    state.viewAt = 0;
    state.pending.clear();
    state.queue = Promise.resolve();
    setBusy(false);
    noticeFromCommand('');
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
    state.token = null;
    state.deviceId = null;
    state.deviceName = "";
    state.epoch += 1;
    state.viewAt = 0;
    state.pending.clear();
    state.queue = Promise.resolve();
    setBusy(false);
    noticeFromCommand('');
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

  /** One line that says what the room is doing, in the room's own words. */
  function describePlayback(playback, room) {
    if (!playback) return "No film loaded";
    if (playback.error) return playback.error;
    var position = playback.positionMs || 0;
    var duration = playback.durationMs || 0;
    var where = duration > 0 ? formatTime(position) + " / " + formatTime(duration) : formatTime(position);
    if (!duration && !position) {
      return room && room.state === "idle" ? "No film loaded" : "Waiting for the film";
    }
    var label = "Paused";
    if (playback.state === "playing") label = "Playing";
    else if (playback.state === "buffering") label = "Buffering";
    else if (playback.state === "loading") label = "Loading";
    else if (playback.state === "ended") label = "Finished";
    else if (playback.state === "seeking") label = "Seeking";
    return label + " · " + where;
  }

  function roomEybrow(room) {
    if (!room) return "NOT CONNECTED";
    if (room.state === "idle" || room.state === "onboarding") return "NO PARTY OPEN";
    if (room.state === "lobby" || room.state === "waiting") return "IN THE LOBBY";
    if (room.state === "paused") return "PAUSED";
    if (room.state === "cinema" || room.state === "playing") return "PLAYING";
    return String(room.state || "").replace(/_/g, " ").toUpperCase();
  }

  function can(capability) {
    var device = state.view && state.view.device;
    if (!device || !Array.isArray(device.capabilities)) return false;
    return device.capabilities.indexOf(capability) !== -1;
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
    list.scrollTop = list.scrollHeight;
  }

  function renderReactions(reactions, allowed) {
    var host = el("reactions");
    if (!host) return;
    host.textContent = "";
    var permitted = can("react");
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
    var permitted = can("watchlist");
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
      button.disabled = !allowed;
      button.addEventListener("click", function () {
        if (!allowed) return;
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
          accepted: true,
        }),
        actionButton("Decline", " button--danger", "schedule.respond", {
          scheduleId: pending.scheduleId,
          accepted: false,
        }),
      ]);
    }

    schedules.forEach(function (schedule) {
      var buttons = [];
      if (room.role === "host") {
        buttons.push(
          actionButton("Cancel", " button--danger", "schedule.cancel", {
            scheduleId: schedule.scheduleId,
          }),
        );
      }
      card("PLANNED", schedule.title, planTime(schedule.startsAtMs), buttons);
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

  function renderRoom(view) {
    if (!view) return;
    var at = typeof view.serverTimeMs === "number" ? view.serverTimeMs : 0;
    if (at && state.viewAt && at < state.viewAt) return;
    if (at) state.viewAt = at;
    // Every live view overtakes the polls that were already running when it
    // arrived: their failure is older news than this projection (MP-113).
    state.settledSeq = state.pollSeq;
    state.view = view;
    show("room");
    setConnection("live", "Live");

    var transport = el("transport");
    var playback = view.playback || {};
    var room = view.room || {};
    text("room-state", roomEybrow(room));
    text("room-title", room.role === "host" ? "Your party" : "You're in the party");
    text("room-role", room.role === "host" ? "Host" : "Guest");

    var control = can("controlPlayback") && (!room.hostOnlyControls || room.role === "host");
    var play = el("toggle");
    var back = el("seek-back");
    var forward = el("seek-forward");
    var playing = playback.state === "playing";
    if (play) {
      play.disabled = !control || room.state === "ended" || playbackCommandPending();
      play.setAttribute("aria-label", playing ? "Pause" : "Play");
      play.setAttribute("data-action", playing ? "pause" : "play");
      play.innerHTML = playing
        ? '<svg viewBox="0 0 24 24" aria-hidden="true" width="26" height="26"><path d="M8 5h3v14H8zM13 5h3v14h-3z" fill="currentColor"/></svg>'
        : '<svg viewBox="0 0 24 24" aria-hidden="true" width="26" height="26"><path d="M8 5l11 7-11 7z" fill="currentColor"/></svg>';
    }
    if (back) back.disabled = !control || room.state === "ended" || playbackCommandPending();
    if (forward) forward.disabled = !control || room.state === "ended" || playbackCommandPending();
    if (transport) transport.hidden = view.screen !== "cinema" && room.state === "idle";

    text("playback-readout", describePlayback(playback, room));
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
        : "Playback permission is off for this phone. Change it on the laptop.";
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
      var chatAllowed = can("sendChat");
      if (chatInput) {
        chatInput.disabled = !chatAllowed;
        chatInput.placeholder = chatAllowed ? "Say something" : "Chat is off for this phone";
      }
      if (chatSend) chatSend.disabled = !chatAllowed;
    }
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
      if (result.status === 401) return handleUnauthorized();
      if (result.status !== 200 || !result.payload || !result.payload.state) {
        if (seq <= state.settledSeq) return;
        return showOffline(
          (result.payload && result.payload.error && result.payload.error.message) ||
            "The desktop answered with something this phone did not understand.",
        );
      }
      renderRoom(result.payload.state);
    } catch {
      if (token !== state.token || epoch !== state.epoch) return;
      // This poll is only allowed to report a loss if nothing live has arrived
      // since it started; a newer view already superseded it.
      if (seq <= state.settledSeq) return;
      showOffline("Check that Movie Party is open on the desktop and that both devices are on your Tailscale network.");
    }
  }

  function playbackCommandPending() {
    return state.pending.has("transport");
  }

  function send(action, extra) {
    if (!state.token) return Promise.resolve(false);
    var transport = action === "play" || action === "pause" || action === "seek";
    if (transport && (el("toggle") && el("toggle").disabled)) return Promise.resolve(false);
    var key = transport ? "transport" : action + JSON.stringify(extra || {});
    if (state.pending.has(key)) return state.pending.get(key);
    var token = state.token;
    var epoch = state.epoch;
    var command = state.queue
      .then(function () {
        // A command queued for a session that has since been unpaired or
        // replaced is dropped rather than sent with a stale credential.
        if (token !== state.token || epoch !== state.epoch) return false;
        return runCommand(action, extra, token, epoch);
      })
      .catch(function () { return false; })
      .finally(function () {
        if (state.pending.get(key) !== command) return;
        state.pending.delete(key);
        if (transport) updateTransport();
      });
    state.pending.set(key, command);
    state.queue = command;
    if (transport) updateTransport();
    return command;
  }

  function updateTransport() {
    var room = state.view && state.view.room;
    var disabled = !room || !can("controlPlayback") || room.state === "ended" ||
      (room.hostOnlyControls && room.role !== "host") || playbackCommandPending();
    ["toggle", "seek-back", "seek-forward"].forEach(function (id) {
      var node = el(id);
      if (node) node.disabled = disabled;
    });
  }

  async function runCommand(action, extra, token, epoch) {
    state.busy = true;
    setBusy(true);
    try {
      var body = { action: action, requestId: nextRequestId() };
      Object.keys(extra || {}).forEach(function (key) {
        body[key] = extra[key];
      });
      var result;
      try {
        result = await api("/api/command", { method: "POST", body: body });
      } catch (first) {
        if (token !== state.token || epoch !== state.epoch) return false;
        // A lost response may still have been applied on the desktop. Retry
        // once, with the same requestId, so the desktop answers the retry
        // instead of chatting or seeking a second time.
        if (first && first.name === "AbortError") throw first;
        try {
          result = await api("/api/command", { method: "POST", body: body });
        } catch {
          throw first;
        }
      }
      if (token !== state.token || epoch !== state.epoch) return false;
      if (result.status === 401) {
        handleUnauthorized();
        return false;
      }
      if (result.status >= 400) {
        var message =
          (result.payload && result.payload.error && result.payload.error.message) ||
          "The desktop refused that.";
        noticeFromCommand(message);
        return false;
      }
      if (result.payload && result.payload.state) renderRoom(result.payload.state);
      var success = { play: "Play request accepted.", pause: "Pause request accepted.",
        seek: "Seek request accepted.", chat: "Message sent.", react: "Reaction sent." };
      noticeFromCommand(success[action] || "Request accepted.");
      return true;
    } catch {
      if (token === state.token && epoch === state.epoch) {
        showOffline("The desktop stopped answering. Reopen Movie Party on it, then try again.");
      }
      return false;
    } finally {
      if (token === state.token && epoch === state.epoch) {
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
    var submit = el("pair-submit");
    if (submit) submit.disabled = true;
    setConnection("", "Pairing");
    notice("");
    try {
      var result = await api("/api/pair", {
        method: "POST",
        body: { code: digits, deviceName: name || "Phone" },
      });
      if (result.status === 200 && result.payload && result.payload.token) {
        saveCredential(result.payload);
        if (result.payload.state) renderRoom(result.payload.state);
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
        var playing = state.view && state.view.playback && state.view.playback.state === "playing";
        send(playing ? "pause" : "play");
      });
    }
    var back = el("seek-back");
    if (back) back.addEventListener("click", function () { send("seek", { deltaMs: -15000 }); });
    var forward = el("seek-forward");
    if (forward) forward.addEventListener("click", function () { send("seek", { deltaMs: 15000 }); });
    var chatForm = el("chat-form");
    if (chatForm) {
      chatForm.addEventListener("submit", function (event) {
        event.preventDefault();
        var input = el("chat-text");
        var body = input ? input.value.trim() : "";
        if (!body) return;
        send("chat", { text: body }).then(function (delivered) {
          // Keep the typed text when the command did not land, so a queued or
          // refused message can be sent again without retyping it.
          if (delivered && input && input.value.trim() === body) input.value = "";
        });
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
      show("room");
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

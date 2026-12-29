/* Official IFrame API only. No player DOM inspection, ad detection or auth access. */
(() => {
  const config = new URLSearchParams(location.hash.slice(1));
  const video = config.get("video"),
    lease = config.get("lease"),
    parentOrigin = config.get("parent");
  const allowedParents = [
    "null",
    "tauri://localhost",
    "http://tauri.localhost",
    "https://tauri.localhost",
    "http://localhost:1420",
    "http://127.0.0.1:1420",
    "http://127.0.0.1:1421",
  ];
  if (!/^[A-Za-z0-9_-]{11}$/.test(video || "") || !lease || !allowedParents.includes(parentOrigin))
    return;
  const targetParent = parentOrigin === "null" ? "*" : parentOrigin;
  let lastResult = null, active = null;
  // Exactly one command owns this physical lease. The terminal receipt is
  // retained for replay until superseded by the next unique command.
  const settle = (command, outcome) => {
    if (!command) return;
    lastResult = { serial: command.serial, command_id: command.command_id, outcome };
    if (active === command) active = null;
    post();
  };
  let player,
    stopped = false,
    visible = false,
    played = false,
    previousSample = null,
    seq = 0,
    serial = 0,
    execution = 0,
    metadata = null,
    blocked = false,
    initialized = false,
    startupFailed = false,
    gestureRequired = false,
    playerError = null;
  // Invalid/unavailable title (2/100), owner embedding refusal (101/150),
  // missing identifying referrer (153), and unknown future provider errors
  // end this exact lease. Only the existing HTML5 error recovery remains. A PLAYING event
  // is not provider authorization. Only a new user-approved attachment may
  // try a different/appropriately configured official player.
  const terminalRefusal = (code) => code !== null && code !== 5;
  const observedVideo = () => {
    try {
      const url = new URL(player?.getVideoUrl() || "https://www.youtube.com/");
      return url.protocol === "https:" && ["youtube.com", "www.youtube.com"].includes(url.hostname)
        ? url.searchParams.get("v") : null;
    } catch { return null; }
  };
  const diagnostic = () => playerError ?? (startupFailed ? 1001 : gestureRequired ? 1000 : null);
  const post = () => {
    if (stopped) return;
    // An explicit failure must be reportable even when the API is not ready
    // or one of its getters throws. Never manufacture playback evidence.
    let sample = { id: null, duration: 0, position: 0, state: -1, fraction: 0 };
    if (initialized) {
      try {
        sample = {
          id: observedVideo(),
          duration: player.getDuration() || 0,
          position: player.getCurrentTime() || 0,
          state: player.getPlayerState() ?? -1,
          fraction: player.getVideoLoadedFraction() || 0,
        };
      } catch {
        played = false;
        previousSample = null;
        if (diagnostic() === null) return;
      }
    }
    try {
      const { id, duration, position, state, fraction } = sample;
      if (id !== video || playerError !== null || startupFailed || state === -1 || state === 5 || (previousSample
          && Math.abs(duration - previousSample.duration) > 1.5)) {
        played = false;
        previousSample = null;
      }
      if (id === video && playerError === null && !startupFailed) {
        if (previousSample?.state === 1 && (state === 1 || state === 2)
            && position - previousSample.position >= 0.05) {
          played = true;
          // A fresh matching advance, not a command or state event alone,
          // proves recovery from an autoplay/gesture refusal.
          gestureRequired = false;
        }
        previousSample = { duration, position, state };
      }
      const error = diagnostic();
      const ready = error === null && played && (state === 1 || state === 2);
      parent.postMessage(
        {
          type: "movieparty-youtube",
          lease,
          seq: ++seq,
          observedAtMs: Date.now(),
          videoId: id,
          player: {
            position_ms: Math.max(0, Math.round(position * 1000)),
            duration_ms: Math.max(0, Math.round(duration * 1000)),
            buffer_ms: Math.max(0, Math.round((duration * fraction - position) * 1000)),
            ready_state: ready ? 4 : 2,
            paused: state !== 1,
            ended: state === 0,
            seeking: state === 3,
          },
          playable: id === video && ready && visible,
          ...(error === null ? {} : { error }),
          metadata,
          result: lastResult,
        },
        targetParent,
      );
    } catch {
      /* A later heartbeat retries the current observation. */
    }
  };
  const failStartup = () => {
    if (stopped || initialized) return;
    startupFailed = true;
    played = false;
    previousSample = null;
    post();
  };
  const dispose = () => {
    if (stopped) return;
    stopped = true;
    clearInterval(timer);
    clearTimeout(startup);
    execution++;
    try {
      if (!terminalRefusal(playerError) && observedVideo() === video) player?.pauseVideo();
    } catch {
      /* The owned player must still be destroyed if pause is refused. */
    }
    try {
      player?.destroy();
    } catch {
      /* already gone */
    }
  };
  window.addEventListener("beforeunload", dispose);
  const wait = () => new Promise((resolve) => setTimeout(resolve, 80));
  window.addEventListener("message", async (event) => {
    const command = event.data;
    if (
      event.source !== parent ||
      event.origin !== parentOrigin ||
      command?.lease !== lease ||
      stopped
    )
      return;
    if (command.type === "dispose") {
      dispose();
      return;
    }
    if (command.type === "visible") {
      const wasVisible = visible;
      visible = command.visible === true;
      if (wasVisible && !visible) {
        if (!active || active.action !== "PAUSE") {
          execution++;
          if (active) settle(active, "CANCELLED");
        }
        try {
          if (!terminalRefusal(playerError) && observedVideo() === video) player?.pauseVideo();
        } catch {
          /* API still loading */
        }
      }
      return;
    }
    if (
      command.type !== "command" ||
      !Number.isSafeInteger(command.serial) ||
      typeof command.command_id !== "string" || !command.command_id ||
      command.serial < serial ||
      !initialized ||
      !player
    )
      return;
    if (
      !["PLAY", "PAUSE", "SEEK"].includes(command.action) ||
      !Number.isSafeInteger(command.target_ms) ||
      command.target_ms < 0
    )
      return;
    if (command.serial === serial) {
      if (lastResult?.command_id === command.command_id && lastResult.serial === serial) post();
      return;
    }
    if (active) settle(active, "CANCELLED");
    serial = command.serial;
    active = command;
    lastResult = null;
    const own = ++execution;
    blocked = false;
    let outcome = "REJECTED";
    try {
      if (!Number.isFinite(command.expires_at_ms) || Date.now() > command.expires_at_ms) {
        settle(command, "TIMED_OUT");
        return;
      }
      if (observedVideo() !== video || playerError !== null || (command.action === "PLAY" && !visible))
        throw new Error("player not verified");
      const startPosition = player.getCurrentTime();
      const startDuration = player.getDuration() || 0;
      // Zero duration means no verified finite seekable timeline; it can be
      // missing metadata, not proof of a live stream. YouTube also reports
      // elapsed duration for live streams. As before, refuse unbounded seeks;
      // a real live/VOD classification requires separately trusted metadata.
      // Ads stay YouTube's own content — only the official player API is used,
      // never ad elements, so nothing here blocks, skips or bypasses them.
      const noFiniteDuration = startDuration === 0;
      if (command.action === "SEEK" && noFiniteDuration) {
        outcome = "REJECTED";
      } else {
        if (command.action === "PAUSE") player.pauseVideo();
        else if (command.action === "SEEK") {
          player.pauseVideo();
          player.seekTo(command.target_ms / 1000, true);
        } else {
          if (!noFiniteDuration && Math.abs(startPosition - command.target_ms / 1000) > 0.25)
            player.seekTo(command.target_ms / 1000, true);
          player.playVideo();
        }
        let stable = 0, previous = null;
        for (let n = 0; n < 30 && !stopped && own === execution; n++) {
          await wait();
          if (stopped || own !== execution) return;
          // A wrong title or changed timeline is never operated on, even by
          // timeout cleanup. Only the official API is used; no ad inspection
          // or bypass, and an indistinguishable ad is not independently verified.
          if (observedVideo() !== video || playerError !== null
              || Math.abs((player.getDuration() || 0) - startDuration) > 1.5) break;
          if (Date.now() > command.expires_at_ms) {
            if (command.action === "PLAY") player.pauseVideo();
            outcome = "TIMED_OUT";
            break;
          }
          if (blocked) {
            outcome = "GESTURE_REQUIRED";
            break;
          }
          const state = player.getPlayerState(),
            position = player.getCurrentTime();
          // Without a verified finite timeline, only actual advancement from
          // the observed starting point can be measured, not absolute sync.
          const close =
            noFiniteDuration || Math.abs(position * 1000 - command.target_ms) <= 1500;
          const advanced = position > (noFiniteDuration ? startPosition : command.target_ms / 1000) + 0.05
            && (previous === null || position - previous >= 0.02);
          const paused = state === 2 && (previous === null || Math.abs(position - previous) <= 0.025);
          previous = position;
          if (
            close &&
            (command.action === "PLAY" ? state === 1 && advanced : paused)
          ) {
            if (++stable >= 3) {
              outcome = "APPLIED";
              break;
            }
          } else {
            stable = 0;
          }
        }
      }
    } catch {
      outcome = blocked ? "GESTURE_REQUIRED" : "REJECTED";
    }
    if (own === execution) {
      settle(command, outcome);
    }
  });
  const timer = setInterval(() => post(), 300);
  const startup = setTimeout(failStartup, 15000);
  window.onYouTubeIframeAPIReady = () => {
    if (stopped || player) return;
    try {
      player = new window.YT.Player("player", {
        width: "100%",
        height: "100%",
        videoId: video,
        playerVars: {
          autoplay: 0,
          controls: 1,
          fs: 0,
          playsinline: 1,
          origin: location.origin,
          widget_referrer: "https://app.movieparty.desktop",
        },
        events: {
          onReady: () => {
            if (stopped || initialized || terminalRefusal(playerError)) return;
            try {
              player.cueVideoById(video);
              initialized = true;
              startupFailed = false;
              clearTimeout(startup);
              post();
            } catch {
              failStartup();
            }
          },
          onStateChange: (event) => {
            if (initialized && event.data === 1 && observedVideo() === video && !terminalRefusal(playerError)) {
              playerError = null;
            }
            post();
          },
          onError: (event) => {
            if (stopped) return;
            played = false;
            previousSample = null;
            // Preserve the first authoritative refusal; a subsequent local
            // or provider error cannot replace it or reopen this lease.
            if (!terminalRefusal(playerError)) {
              // The official onError callback is not a source of our private
              // gesture/startup diagnostics (1000/1001), even if it supplies
              // those integers. Unrecognized/malformed codes fail closed.
              playerError = [2, 5, 100, 101, 150, 153].includes(event?.data) ? event.data : 1002;
            }
            if (terminalRefusal(playerError)) {
              clearTimeout(startup);
              if (active) {
                execution++;
                settle(active, "REJECTED");
                return;
              }
            }
            post();
          },
          onAutoplayBlocked: () => {
            blocked = true;
            gestureRequired = true;
            played = false;
            previousSample = null;
            post();
          },
        },
      });
    } catch {
      failStartup();
    }
  };
  const script = document.createElement("script");
  script.src = "https://www.youtube.com/iframe_api";
  script.onerror = failStartup;
  document.head.appendChild(script);
  fetch(
    `https://www.youtube.com/oembed?url=${encodeURIComponent(`https://www.youtube.com/watch?v=${video}`)}&format=json`,
    { credentials: "omit", referrerPolicy: "strict-origin-when-cross-origin" },
  )
    .then((response) => {
      if (!response.ok) throw new Error("metadata unavailable");
      return response.json();
    })
    .then((value) => {
      metadata = { title: value.title, channel: value.author_name, thumbnail: value.thumbnail_url };
      post();
    })
    .catch(() => {
      /* Actual selected title remains available from room metadata. */
    });
})();

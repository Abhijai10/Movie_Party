import { getCurrentWindow } from "@tauri-apps/api/window";
import { Ghost, Maximize, ShieldOff } from "lucide-react";
import { useCallback, useEffect, useRef, useState } from "react";
import { setGhostMode, setPrivacyMode, type AppSnapshot } from "../../backend/appRuntime";
import type { RoomCall } from "../../call/useRoomCall";

type Mode = "ghost" | "privacy";
type ModeKey = Pick<KeyboardEvent, "metaKey" | "ctrlKey" | "shiftKey" | "key">;

export function roomModeShortcut(event: ModeKey): Mode | null {
  if (!(event.metaKey || event.ctrlKey) || !event.shiftKey) return null;
  const key = event.key.toLowerCase();
  return key === "m" ? "ghost" : key === "p" ? "privacy" : null;
}

export function useRoomModes(snapshot: AppSnapshot | null, apply: (next: AppSnapshot) => void,
  suspend: RoomCall["suspend"]) {
  const inRoom = Boolean(snapshot?.room.active);
  const ghost = Boolean(snapshot?.ghostMode && !snapshot.privacyMode);
  const privacy = Boolean(snapshot?.privacyMode);
  const generation = inRoom || ghost || privacy ? snapshot?.sessionGeneration ?? null : null;
  const [pending, setPending] = useState(false);
  const [notice, setNotice] = useState("");
  const request = useRef<number | null>(null);
  const change = useCallback((mode: Mode) => {
    if (generation === null || request.current !== null || (mode === "ghost" && privacy)) return;
    const entering = mode === "privacy" ? !privacy : !ghost;
    if (!inRoom && entering) return;
    const restoreListener = mode === "privacy" && entering ? suspend() : undefined;
    request.current = generation;
    setPending(true);
    setNotice("");
    const command = mode === "privacy" ? setPrivacyMode : setGhostMode;
    void command(entering, generation).then(apply).catch(() => {
      setNotice(mode === "privacy" && entering
        ? "Could not enter Privacy Mode. Your camera and microphone stay off."
        : "Could not change the mode. Try again.");
    }).finally(() => {
      restoreListener?.();
      request.current = null;
      setPending(false);
    });
  }, [generation, ghost, privacy, inRoom, suspend, apply]);

  useEffect(() => {
    if (generation === null) return;
    const onKey = (event: KeyboardEvent) => {
      if (event.defaultPrevented || event.isComposing || event.altKey) return;
      const mode = roomModeShortcut(event);
      if (!mode) return;
      event.preventDefault();
      if (!event.repeat) change(mode);
    };
    window.addEventListener("keydown", onKey);
    return () => { window.removeEventListener("keydown", onKey); };
  }, [generation, change]);

  return { active: generation !== null, inRoom, ghost, privacy, pending, notice, change };
}

export function RoomModeControls({ modes, fullscreen = false }: {
  modes: ReturnType<typeof useRoomModes>; fullscreen?: boolean;
}) {
  const { inRoom, ghost, privacy, pending, notice, change } = modes;
  const showExit = privacy ? "privacy" : ghost ? "ghost" : null;
  const recovery = useRef<HTMLButtonElement>(null);
  const fullscreenBusy = useRef(false);
  const [screenError, setScreenError] = useState("");
  useEffect(() => {
    if (showExit && !pending) recovery.current?.focus({ preventScroll: true });
  }, [showExit, pending]);

  const toggleFullscreen = async () => {
    if (fullscreenBusy.current) return;
    fullscreenBusy.current = true;
    setScreenError("");
    try {
      const main = getCurrentWindow();
      await main.setFullscreen(!(await main.isFullscreen()));
    } catch {
      setScreenError("Could not switch fullscreen. Use the window controls.");
    } finally {
      fullscreenBusy.current = false;
    }
  };

  return (
    <div className="room-mode-controls" role="group" aria-label="Display and privacy" aria-busy={pending}>
      <button ref={showExit === "ghost" ? recovery : undefined}
        type="button" data-testid="room-ghost-mode" disabled={pending || privacy || (!inRoom && !ghost)}
        aria-keyshortcuts="Control+Shift+M Meta+Shift+M" aria-pressed={ghost}
        title="Hide chat and call overlays without changing your camera or microphone"
        aria-label={ghost ? "Exit Ghost Mode" : "Ghost Mode"}
        onClick={() => { change("ghost"); }}>
        <Ghost aria-hidden="true" size={17} />{ghost ? "Exit Ghost" : "Ghost"}
      </button>
      <button ref={showExit === "privacy" ? recovery : undefined}
        type="button" data-testid="room-privacy-mode" disabled={pending || (!inRoom && !privacy)}
        aria-keyshortcuts="Control+Shift+P Meta+Shift+P" aria-pressed={privacy}
        title="Hide social overlays and switch off your camera and microphone"
        aria-label={privacy ? "Exit Privacy Mode" : "Privacy Mode"}
        onClick={() => { change("privacy"); }}>
        <ShieldOff aria-hidden="true" size={17} />{privacy ? "Exit Privacy" : "Privacy"}
      </button>
      {fullscreen && (
        <button type="button" data-testid="room-fullscreen"
          aria-label="Toggle Movie Party fullscreen" title="Toggle Movie Party fullscreen"
          onClick={() => { void toggleFullscreen(); }}><Maximize aria-hidden="true" size={17} /></button>
      )}
      {notice || screenError ? <span className="room-mode-notice" role="status">{notice || screenError}</span> : null}
    </div>
  );
}

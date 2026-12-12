import { useCallback, useEffect, useRef, useState } from "react";
import { Subtitles, AudioLines, X } from "lucide-react";

import {
  addExternalSubtitle,
  getPlaybackTracks,
  pickSubtitleFile,
  selectPlaybackTrack,
  type PlaybackTrack,
  type PlaybackTracks,
} from "../../backend/appRuntime";

/**
 * M16: the audio and subtitle picker.
 *
 * The movie is rendered by libmpv on this device, so track choice is local to
 * this participant and never synchronised — two people can watch the same room
 * with different subtitle languages. The list comes from libmpv itself, so it
 * cannot offer a track the file does not carry.
 *
 * Styling lives in styles.css under `.track-menu*` rather than in utility
 * classes: the repository ships a compiled Tailwind build with no pipeline, so
 * a new utility class would not exist.
 */

type TrackMenuProps = {
  /** Hidden with the rest of the dock, and inert while hidden. */
  visible: boolean;
  /** Reports the live list so the chat bubble zone knows a subtitle is up. */
  onTracksChange?: (tracks: PlaybackTracks | null) => void;
};

type LoadState =
  | { status: "loading" }
  | { status: "ready"; tracks: PlaybackTracks }
  | { status: "error"; message: string };

export function trackLabel(track: PlaybackTrack): string {
  const language = track.language?.toUpperCase() ?? track.title ?? `Track ${String(track.id)}`;
  return track.codec ? `${language} · ${track.codec.toUpperCase()}` : language;
}

function offLabel(kind: PlaybackTrack["kind"]): string {
  return kind === "audio" ? "No audio" : "Subtitles off";
}

export function TrackMenu({ visible, onTracksChange }: TrackMenuProps) {
  const [open, setOpen] = useState(false);
  const [state, setState] = useState<LoadState>({ status: "loading" });
  const [pending, setPending] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const triggerRef = useRef<HTMLButtonElement | null>(null);
  const panelRef = useRef<HTMLDivElement | null>(null);

  const load = useCallback(() => {
    setState({ status: "loading" });
    void getPlaybackTracks()
      .then((tracks) => {
        setState({ status: "ready", tracks });
        onTracksChange?.(tracks);
      })
      .catch((error: unknown) => {
        setState({
          status: "error",
          message: error instanceof Error ? error.message : String(error),
        });
      });
  }, [onTracksChange]);

  // Read the list once the dock becomes visible: the player only knows its
  // tracks after the media is loaded, which is after this component mounts.
  useEffect(() => {
    if (!visible || open) {
      return;
    }
    load();
  }, [visible, open, load]);

  useEffect(() => {
    if (!open) {
      return;
    }
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key === "Escape") {
        setOpen(false);
        triggerRef.current?.focus();
      }
    };
    document.addEventListener("keydown", onKeyDown);
    panelRef.current?.focus();
    return () => {
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [open]);

  useEffect(() => {
    if (!visible) {
      setOpen(false);
    }
  }, [visible]);

  const choose = useCallback(
    (kind: PlaybackTrack["kind"], id: number | null) => {
      if (pending) {
        return;
      }
      setPending(true);
      setNotice(null);
      void selectPlaybackTrack(kind, id)
        .then((tracks) => {
          setState({ status: "ready", tracks });
          onTracksChange?.(tracks);
        })
        .catch((error: unknown) => {
          setNotice(
            error instanceof Error
              ? error.message
              : "Movie Party could not change the track.",
          );
        })
        .finally(() => {
          setPending(false);
        });
    },
    [onTracksChange, pending],
  );

  const tracks = state.status === "ready" ? state.tracks : null;
  const hasTracks = Boolean(tracks && (tracks.audio.length > 0 || tracks.subtitles.length > 0));

  const loadSubtitleFile = useCallback(() => {
    if (pending) {
      return;
    }
    setPending(true);
    setNotice(null);
    void pickSubtitleFile()
      .then((path) => (path ? addExternalSubtitle(path) : null))
      .then((result) => {
        if (!result) {
          return;
        }
        setState({ status: "ready", tracks: result });
        onTracksChange?.(result);
      })
      .catch((error: unknown) => {
        setNotice(
          error instanceof Error
            ? error.message
            : "Movie Party could not load that subtitle file.",
        );
      })
      .finally(() => {
        setPending(false);
      });
  }, [onTracksChange, pending]);

  return (
    <div
      className="track-menu"
      data-testid="track-menu"
      style={{ opacity: visible ? 1 : 0, pointerEvents: visible ? "auto" : "none" }}
    >
      <button
        ref={triggerRef}
        type="button"
        onClick={() => {
          setOpen((current) => !current);
        }}
        aria-expanded={open}
        aria-controls="track-menu-panel"
        aria-label="Audio and subtitle tracks"
        className="track-menu__trigger"
        data-testid="track-menu-trigger"
      >
        <Subtitles aria-hidden="true" />
      </button>

      {open ? (
        <div
          ref={panelRef}
          id="track-menu-panel"
          role="dialog"
          aria-label="Audio and subtitle tracks"
          tabIndex={-1}
          className="track-menu__panel"
          data-testid="track-menu-panel"
        >
          <div className="track-menu__header">
            <p>Tracks</p>
            <button
              type="button"
              onClick={() => {
                setOpen(false);
                triggerRef.current?.focus();
              }}
              aria-label="Close tracks"
              className="track-menu__close"
            >
              <X aria-hidden="true" />
            </button>
          </div>

          {state.status === "loading" ? (
            <div aria-live="polite" data-testid="track-menu-loading">
              <p className="track-menu__note">Reading the file's tracks…</p>
              <div className="track-menu__skeletons" aria-hidden="true">
                <span />
                <span />
              </div>
            </div>
          ) : null}

          {state.status === "error" ? (
            <div data-testid="track-menu-error">
              <p className="track-menu__note">{state.message}</p>
              <button type="button" onClick={load} className="track-menu__retry">
                Try again
              </button>
            </div>
          ) : null}

          {state.status === "ready" && !hasTracks ? (
            <p className="track-menu__note" data-testid="track-menu-empty">
              Movie Party has not loaded a track list yet. Start the movie and open
              this again.
            </p>
          ) : null}

          {tracks && hasTracks ? (
            <>
              <TrackGroup
                title="Audio"
                icon={<AudioLines aria-hidden="true" />}
                kind="audio"
                tracks={tracks.audio}
                selected={tracks.selectedAudio}
                pending={pending}
                onChoose={choose}
              />
              <TrackGroup
                title="Subtitles"
                icon={<Subtitles aria-hidden="true" />}
                kind="subtitle"
                tracks={tracks.subtitles}
                selected={tracks.selectedSubtitle}
                pending={pending}
                onChoose={choose}
              />
            </>
          ) : null}

          {notice ? (
            <p className="track-menu__note" role="status" data-testid="track-menu-notice">
              {notice}
            </p>
          ) : null}

          <button
            type="button"
            onClick={loadSubtitleFile}
            disabled={pending}
            className="track-menu__load"
            data-testid="track-menu-load-subtitle"
          >
            Load subtitle file…
          </button>
        </div>
      ) : null}
    </div>
  );
}

type TrackGroupProps = {
  title: string;
  icon: React.ReactNode;
  kind: PlaybackTrack["kind"];
  tracks: PlaybackTrack[];
  selected: number | null;
  pending: boolean;
  onChoose: (kind: PlaybackTrack["kind"], id: number | null) => void;
};

function TrackGroup({ title, icon, kind, tracks, selected, pending, onChoose }: TrackGroupProps) {
  const options: Array<{ id: number | null; label: string }> = [
    { id: null, label: offLabel(kind) },
    ...tracks.map((track) => ({ id: track.id, label: trackLabel(track) })),
  ];
  return (
    <fieldset className="track-menu__group">
      <legend>
        {icon}
        {title}
      </legend>
      <div role="radiogroup" aria-label={title}>
        {options.map((option) => {
          const checked = option.id === selected;
          return (
            <button
              key={option.id ?? "off"}
              type="button"
              role="radio"
              aria-checked={checked}
              disabled={pending}
              onClick={() => {
                onChoose(kind, option.id);
              }}
              className="track-menu__option"
              data-checked={checked ? "true" : "false"}
            >
              <span>{option.label}</span>
              {checked ? <span aria-hidden="true">✓</span> : null}
            </button>
          );
        })}
      </div>
    </fieldset>
  );
}

import { DesktopBackButton } from "../components/mp/DesktopPageHeader";
import { displaySectionTitleClass, secondaryBodyClass, fieldIntroClass, sourceBodyNoteClass, sectionEyebrowClass, fieldEyebrowClass } from "../components/mp/classTokens";
import { AnimatePresence, m } from "framer-motion";
import {
  AlertCircle,
  ArrowRight,
  CheckCircle2,
  Film,
  Link2,
  Loader2,
  Play,
  Upload,
  X,
} from "lucide-react";
import { getCurrentWebview } from "@tauri-apps/api/webview";
import { useCallback, useEffect, useState } from "react";
import {
  pickMediaFile,
  type ExactProgress,
  type ProviderCapability,
  type ProviderMode,
  type ProviderResume,
} from "../backend/appRuntime";
import { DirectCheckProgress } from "../components/mp/DirectVideoLink";
import { CinemaButton } from "../components/mp/CinemaButton";
import { SilkBackground } from "../components/mp/SilkBackground";
import { SourceCard } from "../components/mp/SourceCard";
import { useResolvedLink, exactCost } from "../providers/pasteLink";
import { StreamingPartySetup } from "./StreamingPartySetup";
import {
  droppedPathErrorMessage,
  mediaFileNameFromPath,
  usableDroppedPath,
} from "./createPartySource";

type SourceKind = "local" | "stream" | "link";

export type CreatePartyRequest =
  | { source: "local"; mediaPath: string | null }
  | {
      source: "provider";
      providerId: string;
      url: string;
      mode: ProviderMode;
      selectionKey: string;
      resumeId?: string;
    }
  | { source: "link"; url: string; resumeId?: string }
  | { source: "youtube"; url: string }
  | { source: "manualWebsite" };

type CreatePartyViewProps = {
  isCreating: boolean;
  directVerification?: ExactProgress;
  error: string | null;
  /**
   * M9A: the source the user already chose on Home ("Watch a local movie" /
   * "Watch online"). When present the source chooser folds away, so the
   * screen asks only for the movie.
   */
  initialSource?: SourceKind;
  providerResume?: ProviderResume | null;
  directResumeId?: string | null;
  providerCapabilities: ProviderCapability[];
  onBack: () => void;
  onCreateParty: (request: CreatePartyRequest) => Promise<boolean>;
};

const sources = [
  { key: "local", icon: Film, title: "Local movie", desc: "A downloaded film on this device." },
  {
    key: "stream",
    icon: Play,
    title: "Streaming provider",
    desc: "Find a title or play an eligible YouTube video.",
  },
  {
    key: "link",
    icon: Link2,
    title: "Paste video link",
    desc: "Direct video, YouTube or website.",
  },
] as const;

export function CreatePartyView({
  isCreating,
  directVerification,
  error,
  initialSource,
  providerResume = null,
  directResumeId = null,
  providerCapabilities,
  onBack,
  onCreateParty,
}: CreatePartyViewProps) {
  const [selected, setSelected] = useState<SourceKind>(initialSource ?? "local");
  // M9A: a starter from Home pins the choice so the source cards do not
  // re-ask a decision the user already made. "Change source" reopens them
  // (the advanced path) without losing the preselected value.
  const [sourcePinned, setSourcePinned] = useState(initialSource != null);
  const [dragOver, setDragOver] = useState(false);
  const [path, setPath] = useState("");
  const [status, setStatus] = useState<"idle" | "error">("idle");
  /** Honest reason a local source was refused (F3). */
  const [sourceError, setSourceError] = useState<string | null>(null);
  const [preparing, setPreparing] = useState(false);

  const pick = (key: SourceKind) => {
    setSelected(key);
    setStatus("idle");
    setSourceError(null);
    setPath("");
    setPreparing(false);
  };

  /**
   * Accept a dropped selection.
   *
   * Only a real filesystem path counts, because the backend is handed
   * `mediaPath` and nothing else. A browser `File` carries no path, so
   * treating one as a selection is what produced a cinema room with no
   * media (F3). When a drop cannot be used we say so rather than showing a
   * selection that can never play.
   */
  const applyDroppedPaths = useCallback((paths: readonly string[]) => {
    const usable = usableDroppedPath(paths);
    if (usable == null) {
      setStatus("error");
      setSourceError(droppedPathErrorMessage(paths));
      return;
    }
    setPath(usable);
    setSourceError(null);
    setStatus("idle");
  }, []);

  // Native drag-and-drop is the platform mechanism that yields real paths.
  // Tauri intercepts file drops at the window level, so the HTML5 handlers
  // on the dropzone only drive the hover affordance and report an unusable
  // drop; the path always comes from here.
  useEffect(() => {
    let unlisten: (() => void) | null = null;
    let disposed = false;
    void getCurrentWebview()
      .onDragDropEvent((event) => {
        const payload = event.payload;
        if (payload.type === "enter" || payload.type === "over") {
          setDragOver(true);
          return;
        }
        if (payload.type === "leave") {
          setDragOver(false);
          return;
        }
        setDragOver(false);
        applyDroppedPaths(payload.paths);
      })
      .then((next) => {
        if (disposed) {
          next();
          return;
        }
        unlisten = next;
      })
      .catch(() => {
        // No native drag-drop (browser dev): the HTML5 handlers still run.
      });
    return () => {
      disposed = true;
      unlisten?.();
    };
  }, [applyDroppedPaths]);

  const activeSource = path.trim();
  const hasSelection = Boolean(activeSource);
  const selectedMovieName = mediaFileNameFromPath(path);
  const { decision: linkChoice, hint: linkHint } = useResolvedLink(activeSource, directResumeId != null ? "directResume" : "hostPaste", selected === "link", directResumeId ?? undefined);
  const direct = linkChoice?.actions.includes("checkDirect");
  const youtube = linkChoice?.actions.includes("prepareYoutube");
  const manual = linkChoice?.actions.includes("createManual");
  const linkCanConfirm = direct || youtube;

  const prepare = () => {
    if (isCreating || !hasSelection || (selected === "link" && !linkCanConfirm)) {
      setStatus("error");
      return;
    }
    setStatus("idle");
    if (selected === "link") {
      if (youtube) {
        void onCreateParty({ source: "youtube", url: activeSource });
      } else if (direct) {
        void onCreateParty({ source: "link", url: activeSource, resumeId: directResumeId ?? undefined });
      }
    } else setPreparing(true);
  };

  const create = () => {
    void onCreateParty({ source: "local", mediaPath: activeSource || null });
  };

  return (
    <div className={`create-shell relative w-screen h-screen overflow-hidden ${selected === "link" ? "paste-link-shell" : ""}`}>
      <SilkBackground variant="calm" />

      <header className="create-header relative z-10 flex items-center justify-between px-12 pt-8">
        <DesktopBackButton onBack={onBack} testId="create-back-btn"/>
        <span className={sectionEyebrowClass}>
          Step 01 · Prepare the room
        </span>
      </header>

      <main
        className={`create-main relative z-10 max-w-[1300px] mx-auto px-12 mt-10 grid grid-cols-12 gap-10 h-[calc(100vh-130px)] ${selected === "stream" ? "provider-create-layout" : ""}`}
      >
        <m.section
          initial={{ opacity: 0, y: 20 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.7, ease: "easeOut" }}
          className={`col-span-12 ${selected === "stream" ? "provider-create-sources" : "lg:col-span-7"} flex flex-col`}
        >
          <h1 className="create-title font-serif-display mp-text-fg text-[56px] leading-[0.98] tracking-tight">
            What are we <span className="italic">watching</span> tonight?
          </h1>
          <p className="mt-5 mp-text-secondary text-base max-w-lg leading-relaxed">
            {sourcePinned ? "Pick the movie" : "Choose a source"}, prepare the room, then send the invitation.
          </p>

          {sourcePinned && selected !== "stream" ? (
            /* M9A: the starter from Home already answered "what kind of
               source", so the cards fold into one quiet line. Change is one
               click away for anyone who wants the full chooser. */
            <div className="mt-10 flex items-center gap-3" data-testid="create-source-summary">
              <span
                className="w-10 h-10 rounded-xl flex items-center justify-center shrink-0"
                style={{
                  background: "rgba(159,122,234,0.12)",
                  border: "1px solid rgba(159,122,234,0.3)",
                }}
                aria-hidden="true"
              >
                {(() => {
                  const active = sources.find((s) => s.key === selected);
                  const Icon = active?.icon ?? Film;
                  return <Icon className="w-4 h-4 mp-text-fg" strokeWidth={1.6} />;
                })()}
              </span>
              <p className={secondaryBodyClass}>
                {sources.find((s) => s.key === selected)?.title ?? "Local movie"}
                <span className="mp-text-muted"> — already chosen</span>
              </p>
              <button
                type="button"
                onClick={() => {
                  setSourcePinned(false);
                }}
                className="ml-auto inline-flex items-center gap-1.5 mp-text-secondary hover:mp-text-fg text-xs tracking-wider transition"
                data-testid="create-change-source-btn"
              >
                Change source
              </button>
            </div>
          ) : (
            <div
              className={`create-sources mt-10 grid ${selected === "stream" ? "grid-cols-1" : "grid-cols-3"} gap-4`}
            >
              {sources.map((s) => (
                <SourceCard
                  key={s.key}
                  icon={s.icon}
                  title={s.title}
                  description={s.desc}
                  active={selected === s.key}
                  onClick={() => {
                    pick(s.key);
                  }}
                  testId={`source-${s.key}`}
                />
              ))}
            </div>
          )}

          {/*
            Errors live HERE, directly under the source cards, rather than at
            the bottom of the right-hand panel. The old placement was below the
            fold: at the default window size a failed "Create party" produced a
            message the user could not see at all — it only appeared in
            fullscreen. A failure that silently looks like a no-op is worse than
            the failure itself.
          */}
          {(status === "error" || error) && (
            <div
              role="alert"
              aria-live="assertive"
              className="mt-6 flex items-start gap-2.5 rounded-xl border mp-border-danger mp-bg-danger-wash px-4 py-3 mp-text-danger text-sm leading-relaxed"
              data-testid="create-error"
            >
              <AlertCircle className="w-4 h-4 mt-0.5 shrink-0" />
              <span>
                {error ??
                  sourceError ??
                  (selected === "stream"
                    ? "Choose an available provider, a supported mode, and its matching page URL."
                    : "Unsupported source. Try MP4, MKV or a direct URL.")}
              </span>
            </div>
          )}
        </m.section>

        <m.section
          initial={{ opacity: 0, y: 20 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.7, ease: "easeOut", delay: 0.15 }}
          className={`col-span-12 ${selected === "stream" ? "provider-create-panel" : "lg:col-span-5"} flex flex-col min-h-0`}
        >
          <span className={fieldIntroClass}>
            Selection
          </span>

          <AnimatePresence mode="wait">
            {selected === "local" && (
              <m.div
                key="local"
                initial={{ opacity: 0, y: 10 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -10 }}
                transition={{ duration: 0.3 }}
                hidden={preparing}
                className={preparing ? "hidden" : "flex-1 flex flex-col"}
              >
                <div
                  onDragOver={(e) => {
                    e.preventDefault();
                    setDragOver(true);
                  }}
                  onDragLeave={() => {
                    setDragOver(false);
                  }}
                  onDrop={(e) => {
                    e.preventDefault();
                    setDragOver(false);
                    // The HTML5 drop carries no filesystem path, so it can
                    // never satisfy the backend's mediaPath. The native
                    // drag-drop listener above is the one that accepts a
                    // drop; reaching here means the file genuinely cannot
                    // be opened, so say that instead of faking a selection.
                    applyDroppedPaths([]);
                  }}
                  className={`relative flex-1 rounded-2xl flex flex-col items-center justify-center gap-3 transition ${
                    dragOver
                      ? "border mp-border-accent mp-bg-accent-wash"
                      : "border border-dashed mp-border-border mp-bg-wash hover:mp-border-accent"
                  }`}
                  data-testid="upload-dropzone"
                >
                  {!activeSource ? (
                    /* M9A: this used to be a click-only <div>, so the one
                       control that starts a local movie was invisible to the
                       keyboard and to screen readers. It is a real button
                       now, and it is the only thing in this card. */
                    <button
                      type="button"
                      onClick={() => {
                        void pickMediaFile().then((picked) => {
                          if (picked) {
                            setPath(picked);
                            setSourceError(null);
                            setStatus("idle");
                          }
                        });
                      }}
                      className="flex flex-col items-center justify-center gap-3 w-full h-full rounded-2xl cursor-pointer focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-4 focus-visible:mp-outline-focus"
                      data-testid="upload-pick-btn"
                    >
                      <div
                        className="w-14 h-14 rounded-full flex items-center justify-center"
                        style={{
                          background: "rgba(159,122,234,0.12)",
                          border: "1px solid rgba(159,122,234,0.3)",
                        }}
                        aria-hidden="true"
                      >
                        <Upload className="w-5 h-5 mp-text-fg" strokeWidth={1.5} />
                      </div>
                      <div className="text-center">
                        <p className={displaySectionTitleClass}>Select movie</p>
                        <p className="mp-text-muted text-xs tracking-[0.2em] uppercase mt-2">
                          Click to browse · MP4 · MKV · MOV
                        </p>
                      </div>
                    </button>
                  ) : (
                    <div className="w-full px-8 text-center">
                      <div className="flex items-center justify-center gap-2 mp-text-success text-[11px] tracking-[0.24em] uppercase mb-3">
                        <CheckCircle2 className="w-3.5 h-3.5" aria-hidden="true" /> Selected
                      </div>
                      <p className="font-serif-display text-2xl mp-text-fg create-file-name" title={selectedMovieName}>
                        {selectedMovieName}
                      </p>
                      <div className="mt-4 flex items-center justify-center gap-4">
                        <button
                          type="button"
                          onClick={() => {
                            void pickMediaFile().then((picked) => {
                              if (picked) {
                                setPath(picked);
                                setSourceError(null);
                                setStatus("idle");
                              }
                            });
                          }}
                          className={uploadChangeClass}
                          data-testid="upload-change-btn"
                        >
                          <Upload className="w-3 h-3" aria-hidden="true" /> Change movie
                        </button>
                        <button
                          type="button"
                          onClick={() => {
                            setPath("");
                            setSourceError(null);
                            setStatus("idle");
                          }}
                          className={uploadChangeClass}
                          data-testid="upload-clear-btn"
                        >
                          <X className="w-3 h-3" aria-hidden="true" /> Clear
                        </button>
                      </div>
                    </div>
                  )}
                </div>

                <details className="mt-5 create-advanced">
                  <summary>Advanced: enter a file path</summary>
                  <label className="sr-only" htmlFor="local-path">Local file path</label>
                  <input
                    type="text"
                    value={path}
                    onChange={(e) => {
                      setPath(e.target.value);
                      setSourceError(null);
                      setStatus("idle");
                    }}
                    placeholder="/Users/you/Movies/Inception.mkv"
                    className="mt-2 w-full mp-input font-mono-mp"
                    id="local-path"
                    data-testid="local-path-input"
                  />
                </details>
              </m.div>
            )}

            {selected === "stream" && (
              <div className="streaming-setup-stack">
                <StreamingPartySetup capabilities={providerCapabilities} resume={providerResume}
                  onCreateParty={onCreateParty} creating={isCreating} onPasteLink={() => { pick("link"); }} />
              </div>
            )}

            {selected === "link" && (
              <m.div
                key="link"
                initial={{ opacity: 0, y: 10 }}
                animate={{ opacity: 1, y: 0 }}
                exit={{ opacity: 0, y: -10 }}
                transition={{ duration: 0.3 }}
                className="flex-1 flex flex-col"
              >
                <div className="rounded-2xl border mp-border-rule mp-bg-wash p-6 flex-1 flex flex-col justify-center">
                  <label htmlFor="video-link" className={fieldEyebrowClass}>
                    Paste video link
                  </label>
                  <input
                    type="url"
                    id="video-link"
                    autoFocus
                    maxLength={8192}
                    autoComplete="off"
                    spellCheck={false}
                    disabled={isCreating}
                    value={path}
                    onChange={(e) => {
                      setPath(e.target.value);
                      setStatus("idle");
                    }}
                    onKeyDown={e => { if (e.key === "Enter") { e.preventDefault(); if (linkCanConfirm && !isCreating) prepare(); } }}
                    placeholder="https://example.com/movie.mp4"
                    className="mt-3 w-full bg-transparent border-b mp-border-border pb-3 mp-text-fg text-lg focus:outline-none focus:mp-border-accent transition font-mono-mp"
                    data-testid="link-url-input"
                  />
                  <p className="mt-5 mp-text-muted text-xs leading-relaxed">
                    {directResumeId ? "Paste a fresh link for the same video." : "Pick playback route."}
                    {" "}Direct links stay local. Guests verify their own matching source.
                  </p>
                  <p className={sourceBodyNoteClass} data-testid="paste-link-route" role="status">
                    {linkHint}
                  </p>
                  {linkChoice?.exactFileCheck && !directResumeId && <details className="mt-2 create-advanced text-xs mp-text-muted">
                    <summary>Optional full-file check</summary>
                    <p>MP4/WebM default: sampled. Add trusted <code>#sha256=&lt;64 hex characters&gt;</code> to check all bytes. {exactCost}</p>
                  </details>}
                  <DirectCheckProgress progress={directVerification} />
                  {!directResumeId && manual &&
                    <CinemaButton variant="ghost" size="settings" disabled={isCreating}
                      onClick={() => void onCreateParty({ source: "manualWebsite" })}>
                      Website room (manual playback)
                    </CinemaButton>}
                  {manual && hasSelection && <p className="mp-text-muted text-xs mt-1">
                    Authorized manual playback only. Each viewer verifies access/edition. No link is shared.
                  </p>}
                </div>
              </m.div>
            )}
          </AnimatePresence>

          {selected !== "stream" && (
            <>
              {preparing ? (
                <m.div
                  initial={{ opacity: 0, y: 8 }}
                  animate={{ opacity: 1, y: 0 }}
                  className="mt-6 rounded-2xl p-5"
                  style={{
                    background: "rgba(13, 11, 20, 0.7)",
                    border: "1px solid rgba(159,122,234,0.18)",
                    backdropFilter: "blur(14px)",
                  }}
                >
                  <div className="flex items-center gap-4">
                    <div
                      className="w-12 h-12 rounded-xl flex items-center justify-center"
                      style={{
                        background: "linear-gradient(135deg, #6B46C1, #3D2168)",
                        border: "1px solid rgba(159,122,234,0.25)",
                      }}
                    >
                      <Film className="w-5 h-5 mp-text-fg" strokeWidth={1.6} />
                    </div>
                    <div className="min-w-0">
                      <span className="text-[10px] tracking-[0.24em] uppercase mp-text-muted">
                        Selected source
                      </span>
                      <p className="font-serif-display text-xl mp-text-fg create-file-name" title={selectedMovieName || activeSource}>
                        {selectedMovieName || "Streaming session"}
                      </p>
                    </div>
                  </div>
                  <div className="mt-4 min-w-0">
                    <div className="create-confirm-actions">
                      <CinemaButton
                        variant="ghost"
                        size="compact"
                        disabled={isCreating}
                        onClick={() => {
                          setPreparing(false);
                        }}
                      >
                        Change
                      </CinemaButton>
                      <CinemaButton
                        onClick={create}
                        size="compact"
                        disabled={isCreating}
                        icon={isCreating ? Loader2 : ArrowRight}
                        className={isCreating ? "[&_svg]:animate-spin" : ""}
                        data-testid="create-room-btn"
                      >
                        {isCreating
                          ? "Creating…"
                          : "Create room"}
                      </CinemaButton>
                    </div>
                  </div>
                </m.div>
              ) : (
                <div className="create-prepare-actions mt-6 flex flex-wrap items-center justify-between">
                  <span className={fieldEyebrowClass}>
                    A room code will be generated when ready
                  </span>
                  <CinemaButton
                    onClick={prepare}
                    disabled={!hasSelection || isCreating || (selected === "link" && !linkCanConfirm)}
                    icon={isCreating ? Loader2 : ArrowRight}
                    data-testid="prepare-cinema-btn"
                  >
                    {selected === "link" ? (isCreating ? "Checking video…" : youtube ? "Check YouTube & create" : "Check authorized file & create") : "Prepare Cinema"}
                  </CinemaButton>
                </div>
              )}
            </>
          )}
        </m.section>
      </main>
    </div>
  );
}

const uploadChangeClass = "inline-flex items-center gap-1.5 mp-text-secondary hover:mp-text-fg text-xs focus-visible:outline focus-visible:outline-2 focus-visible:outline-offset-2 focus-visible:mp-outline-focus";

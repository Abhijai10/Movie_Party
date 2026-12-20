import { useEffect, useRef, useState } from "react";
import { CheckCircle2, ExternalLink, Loader2, RefreshCw } from "lucide-react";
import type { ProviderCapability } from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import {
  browseProviderContent,
  canCreateSelectedContent,
  confirmProviderContent,
  createContentQueue,
  getProviderContent,
  prepareProviderContent,
  type ContentChooserSnapshot,
} from "../providers/contentChooser";
import {
  providerEvidence,
  providerEvidenceLabel,
  providerEvidenceTierLabel,
} from "../providers/roomProviderState";
import type { CreatePartyRequest } from "./CreatePartyView";

export function ProviderContentChooser({
  capabilities,
  providerId,
  onProviderChange,
  onOpenProvider,
  onCreateParty,
  isCreating,
  inRoom = false,
}: {
  capabilities: ProviderCapability[];
  providerId: string;
  onProviderChange: (id: string) => void;
  onOpenProvider: (id: string) => Promise<boolean>;
  onCreateParty?: (request: CreatePartyRequest) => Promise<boolean>;
  inRoom?: boolean;
  isCreating: boolean;
}) {
  const [snapshot, setSnapshot] = useState<ContentChooserSnapshot | null>(null);
  const [previewId, setPreviewId] = useState<string | null>(null);
  const [input, setInput] = useState("");
  const [direct, setDirect] = useState(false);
  const [busy, setBusy] = useState(false);
  const [fresh, setFresh] = useState(false);
  const [message, setMessage] = useState<string | null>(null);
  const [pollMessage, setPollMessage] = useState<string | null>(null);
  const [epoch, setEpoch] = useState(0);
  const queue = useRef(createContentQueue());
  const actionActive = useRef(false);
  const creating = useRef(isCreating);
  creating.current = isCreating;
  const current = useRef(providerId);
  current.current = providerId;
  const provider = capabilities.find((p) => p.id === providerId);
  const preview = snapshot?.tabs.find((t) => t.targetId === previewId) ?? null;
  const canCreate =
    preview?.identity?.providerId === providerId &&
    canCreateSelectedContent(snapshot, preview, fresh) &&
    (inRoom || preview.player?.paused === true);

  useEffect(() => {
    let disposed = false;
    let timer: ReturnType<typeof setTimeout>;
    setSnapshot(null);
    setPreviewId(null);
    setFresh(false);
    setMessage(null);
    const poll = async () => {
      try {
        if (actionActive.current || creating.current) return;
        const next = await queue.current(() =>
          disposed || actionActive.current || creating.current
            ? Promise.resolve(null)
            : getProviderContent(providerId),
        );
        if (disposed || !next) return;
        setSnapshot(next);
        setFresh(true);
        setPollMessage(null);
      } catch (error) {
        if (disposed) return;
        setFresh(false);
        setPollMessage(String(error));
      } finally {
        if (!disposed)
          timer = setTimeout(() => {
            void poll();
          }, 2500);
      }
    };
    if (providerId) void poll();
    return () => {
      disposed = true;
      clearTimeout(timer);
    };
  }, [providerId, epoch]);

  const run = async (work: () => Promise<ContentChooserSnapshot | null>) => {
    if (actionActive.current || isCreating) return;
    actionActive.current = true;
    const id = providerId;
    setBusy(true);
    setMessage(null);
    setFresh(false);
    try {
      const next = await queue.current(work);
      if (current.current !== id) return;
      if (next) {
        setSnapshot(next);
        setFresh(true);
      }
    } catch (error) {
      if (current.current === id) setMessage(String(error));
    } finally {
      actionActive.current = false;
      setBusy(false);
    }
  };

  return (
    <section className="provider-chooser" aria-label="Choose provider content">
      <header className="pc-head">
        <p className="pc-eyebrow">Step 02 · Choose the title</p>
        <h2 className="pc-title">What are we watching?</h2>
        <p className="pc-sub">
          Open a title in your chosen browser. For an existing profile, select the tab in the extension first; then confirm it here.
        </p>
      </header>
      <ol className="provider-chooser-steps" aria-label="Selection steps">
        <li>Provider</li>
        <li>Open the browser</li>
        <li>Find the title</li>
        <li>Pick the tab</li>
      </ol>
      <label className="pc-label">Provider</label>
      {/* Themed chips instead of a native <select>: an OS dropdown renders in the
          system's own style and reads as a different application. */}
      <div
        className="pc-providers"
        role="radiogroup"
        aria-label="Choose provider"
        data-testid="provider-select"
      >
        {!capabilities.length && <p className="pc-help">Checking providers…</p>}
        {capabilities.map((p) => (
          <CinemaButton
            key={p.id}
            variant="ghost"
            role="radio"
            aria-checked={p.id === providerId}
            className={`pc-provider${p.id === providerId ? " is-selected" : ""}`}
            disabled={inRoom || busy || isCreating}
            onClick={() => {
              onProviderChange(p.id);
            }}
          >
            {p.displayName}
          </CinemaButton>
        ))}
      </div>
      <p className="pc-help">
        Each viewer signs in with their own account. Nothing is shared between you.
      </p>
      <div className="pc-block-head">
        <span className="pc-num">2</span>
        <h3>Open the browser</h3>
      </div>
      <p className="pc-help">
        The browser opens {provider?.displayName ?? "the provider"}. Sign in there once — it stays
        signed in for next time.
      </p>
      <div className="provider-chooser-actions">
        <CinemaButton
          variant="neutral"
          disabled={busy || isCreating || !provider}
          icon={ExternalLink}
          onClick={() => {
            void run(async () => {
              const opened = await onOpenProvider(providerId);
              if (!opened)
                throw new Error(
                  "Could not open the chosen browser. Check the message above, then retry.",
                );
              return getProviderContent(providerId);
            });
          }}
        >
          {snapshot?.browserReady && fresh
            ? "Reopen or check the chosen browser"
            : `Open ${provider?.displayName ?? "provider"} in the chosen browser`}
        </CinemaButton>
        <CinemaButton
          variant="ghost"
          disabled={busy || isCreating}
          icon={RefreshCw}
          onClick={() => {
            void run(() => getProviderContent(providerId));
          }}
        >
          Refresh tabs
        </CinemaButton>
      </div>
      <p role="status">
        {snapshot?.browserReady && fresh ? "Browser ready" : "Open the chosen browser to begin"} ·{" "}
        {canCreate ? "Selected video ready" : "Content not ready for a party"}
      </p>

      {providerId === "youtube" && (
        <p className="pc-help">
          Search opens YouTube in the chosen browser. Or paste a video link.
        </p>
      )}
      <div role="group" aria-label="Find content" className="provider-chooser-find">
        <div role="group" aria-label="Content lookup mode" className="provider-chooser-actions">
          <CinemaButton
            variant={direct ? "ghost" : "primary"}
            aria-pressed={!direct}
            onClick={() => {
              setDirect(false);
            }}
          >
            Search by title
          </CinemaButton>
          <CinemaButton
            variant={direct ? "primary" : "ghost"}
            aria-pressed={direct}
            onClick={() => {
              setDirect(true);
            }}
          >
            Paste video or title URL
          </CinemaButton>
        </div>
        <label htmlFor="provider-content-input">
          {direct ? "Provider URL" : `Search ${provider?.displayName ?? "provider"}`}
        </label>
        <form
          onSubmit={(event) => {
            event.preventDefault();
            void run(() => browseProviderContent(providerId, input, direct));
          }}
        >
          <input
            id="provider-content-input"
            type={direct ? "url" : "search"}
            maxLength={direct ? 4096 : 300}
            value={input}
            onChange={(event) => {
              setInput(event.target.value);
            }}
            placeholder={direct ? "https://…" : "Movie, show or video title"}
            required
            disabled={busy || isCreating}
          />
          <CinemaButton
            disabled={busy || isCreating || !snapshot?.browserReady || !input.trim()}
            onClick={() => {
              void run(() => browseProviderContent(providerId, input, direct));
            }}
          >
            {direct ? "Open URL in the chosen browser" : "Search in the chosen browser"}
          </CinemaButton>
        </form>
        <p className="pc-help">
          Pick the result in the chosen browser, then confirm its tab here.
        </p>
      </div>

      {(message || pollMessage || snapshot?.issue) && (
        <div role="alert" className="provider-chooser-notice">
          <p>{message ?? pollMessage ?? snapshot?.issue}</p>
          <CinemaButton
            variant="neutral"
            disabled={busy || isCreating}
            onClick={() => {
              setEpoch((value) => value + 1);
            }}
          >
            Retry and refresh
          </CinemaButton>
        </div>
      )}
      {busy && (
        <p role="status" className="provider-chooser-actions">
          <Loader2 size={16} className="animate-spin" /> Checking the chosen browser…
        </p>
      )}

      <h3>Select content from your provider tabs</h3>
      {!snapshot?.tabs.length && (
        <p className="pc-help">
          No tabs yet. Open a title in the chosen browser and it appears here.
        </p>
      )}
      <ul className="provider-chooser-tabs">
        {snapshot?.tabs.map((tab) => (
          <li key={tab.targetId}>
            <div>
              <strong>{tab.title || "Waiting for title"}</strong>
              <p>
                {tab.issue ??
                  (tab.targetId === snapshot.suggestedTargetId
                    ? "Active provider tab"
                    : "Provider tab")}
              </p>
            </div>
            <CinemaButton
              variant={previewId === tab.targetId ? "primary" : "ghost"}
              disabled={busy || isCreating || !tab.identity || Boolean(tab.issue)}
              aria-pressed={previewId === tab.targetId}
              onClick={() => {
                setPreviewId(tab.targetId);
              }}
            >
              Preview title
            </CinemaButton>
          </li>
        ))}
      </ul>
      {preview?.identity && (
        <section className="provider-content-preview" aria-label="Title preview">
          {preview.thumbnailUrl && (
            <img
              src={preview.thumbnailUrl}
              alt={`Thumbnail for ${preview.title}`}
              referrerPolicy="no-referrer"
            />
          )}
          <div>
            <p>{provider?.displayName}</p>
            <h3>{preview.title}</h3>
            <p className="provider-content-url">{preview.identity.allowedUrl}</p>
            <p>
              {preview.playbackReady
                ? "Video loaded in the chosen browser"
                : "Open playback in the chosen browser and wait for the video to load."}
            </p>
            {snapshot?.confirmedKey === preview.selectionKey && (inRoom || preview.player?.paused === true) ? (
              <p className="provider-chooser-actions">
                <CheckCircle2 size={16} /> Selection confirmed
              </p>
            ) : (
              <CinemaButton
                disabled={busy || isCreating || !fresh || Boolean(preview.issue)}
                onClick={() => {
                  void run(() =>
                    inRoom
                      ? confirmProviderContent(providerId, preview.targetId, preview.selectionKey)
                      : prepareProviderContent(providerId, preview.targetId, preview.selectionKey),
                  );
                }}
              >
                Confirm selection
              </CinemaButton>
            )}
          </div>
        </section>
      )}
      {!inRoom && (
        <CinemaButton
          disabled={busy || isCreating || !canCreate}
          data-testid="create-room-btn"
          onClick={() => {
            if (!canCreate || !preview.identity || !snapshot?.confirmedKey) return;
            const url = preview.identity.allowedUrl;
            const selectionKey = snapshot.confirmedKey;
            void run(async () => {
              await onCreateParty?.({
                source: "provider",
                providerId,
                url,
                mode: "PROVIDER_SYNC",
                selectionKey,
              });
              return null;
            });
          }}
        >
          {isCreating ? "Creating party…" : "Create party"}
        </CinemaButton>
      )}
      {provider && (
        <details className="provider-chooser-evidence pc-evidence">
          <summary>Verification details</summary>
          <p role="note">
            {providerEvidenceLabel(providerEvidence(provider.actions))} Check each provider before
            relying on it: docs/PROVIDER_VERIFICATION_CHECKLIST.md
          </p>
          <ul>
            {provider.actions.map((action) => (
              <li key={action.operation}>
                <span>{action.operation.replaceAll("_", " ")}</span>
                <em className={`provider-evidence-${action.evidence.toLowerCase()}`}>
                  {providerEvidenceTierLabel(action.evidence)}
                </em>
                <p>{action.note}</p>
              </li>
            ))}
          </ul>
        </details>
      )}
    </section>
  );
}

import { StreamingCredits } from "./StreamingPartySetup";
import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { AppearanceChoice } from "../components/ThemeControl";
import { BROWSER_CHOICES, DEFAULT_BROWSER, browserChoice, browserLabel, listBrowserAvailability,
  readBrowserPreferences, saveBrowserPreferences, type BrowserAvailability, type BrowserChoice,
  type BrowserPreferences } from "../backend/browserPreferences";
import { ProviderSessionReset } from "./ProviderSessionReset";
import { m } from "framer-motion";
import { ArrowLeft, Download, RotateCcw } from "lucide-react";
import { CinemaButton } from "../components/mp/CinemaButton";
import { CompanionSettings } from "./CompanionSettings";
import { MobileCompanionSettings } from "./MobileCompanionSettings";
import { PlaybackPersonalizationPanel } from "../components/mp/PlaybackPersonalizationPanel";
import {
  announceCallDevicePreferences,
  enumerateCallDevices,
  readCallDevicePreferences,
  type CallDeviceInventory,
  type CallDeviceKind,
  type CallDevicePreferences,
} from "../call/mediaDevices";
import { SilkBackground } from "../components/mp/SilkBackground";
import { StatusIndicator } from "../components/mp/StatusIndicator";
import {
  checkProviderStatus,
  commandErrorMessage,
  getAppMetadataInfo,
  getProviderCapabilities,
  getTailscaleReadiness,
  openProviderBrowser,
  providerSessionErrorMessage,
  setCallDucking,
  setDisplayName,
  type AppSnapshot,
  type ProviderCapability,
  type TailscaleReadiness,
} from "../backend/appRuntime";
import {
  bundledTmdbToken,
  clearTmdbCache,
  getTmdbToken,
  readTmdbStatus,
  setTmdbToken,
} from "../home/tmdbFeed";
import {
  metadataDisplay,
  UNKNOWN_METADATA,
  type MetadataDisplay,
} from "./settingsMetadata";

/**
 * UI_UX_SPEC §55–§62 — Settings.
 *
 * Product-register rules: consistent CinemaButton vocabulary, state-rich
 * but restrained color (amber for destructive-confirm, sky for info),
 * no decorative m. Truth rules: providers show empirical support
 * (§38), Strict Sync is visible but NOT disableable (§56 — it is
 * core product behavior, §14), destructive actions confirm.
 */
/**
 * Label for the provider session control (F10).
 *
 * The action behind it is a status re-check: Movie Party's provider session
 * lives inside its managed browser. This control must not promise a logout;
 * resetting a profile is a separate, confirmed action below. Exported
 * so the honesty of this copy is pinned by a test rather than by review.
 */
export const PROVIDER_RECHECK_LABEL = "Re-check provider session";

type SettingsViewProps = {
  snapshot: AppSnapshot;
  onBack: () => void;
  showPhone?: boolean;
  /** Applied after a successful rename so the whole app sees the new name. */
  onSnapshot?: (next: AppSnapshot) => void;
};

type SettingsSection =
  | "general"
  | "playback"
  | "network"
  | "call"
  | "storage"
  | "providers"
  | "browser"
  | "phone"
  | "privacy"
  | "diagnostics";

const SECTIONS: Array<{ id: SettingsSection; label: string }> = [
  { id: "general", label: "General" },
  { id: "playback", label: "Playback" },
  { id: "network", label: "Network" },
  { id: "call", label: "Call" },
  { id: "storage", label: "Storage" },
  { id: "providers", label: "Providers" },
  { id: "browser", label: "Browser setup" },
  { id: "phone", label: "Phone remote" },
  { id: "privacy", label: "Privacy" },
  { id: "diagnostics", label: "Diagnostics" },
];

function Row({ label, children, hint }: { label: string; children?: React.ReactNode; hint?: string }) {
  return (
    <div className="mp-settings-row border-b mp-border-rule last:border-b-0">
      <div className="min-w-0">
        <p className="text-sm mp-text-fg">{label}</p>
        {hint ? <p className="text-xs mp-text-muted mt-0.5">{hint}</p> : null}
      </div>
      {children ? (
        <div className="mp-settings-row-control text-sm mp-text-secondary">{children}</div>
      ) : null}
    </div>
  );
}

function formatBytes(bytes: number): string {
  if (bytes <= 0) return "0 B";
  const units = ["B", "KB", "MB", "GB", "TB"];
  const exponent = Math.min(Math.floor(Math.log(bytes) / Math.log(1024)), units.length - 1);
  const value = bytes / 1024 ** exponent;
  const label = value >= 10 ? String(Math.round(value)) : value.toFixed(1);
  return `${label} ${units[exponent] ?? "B"}`;
}

export function SettingsView({ snapshot, onBack, onSnapshot, showPhone }: SettingsViewProps) {
  const [section, setSection] = useState<SettingsSection>(showPhone ? "phone" : "general");
  const [preferences, setPreferences] = useState(DEFAULT_BROWSER);
  const [browserAvailability, setBrowserAvailability] = useState<BrowserAvailability[]>([]);
  const [browserSaving, setBrowserSaving] = useState(false);
  const [browserNotice, setBrowserNotice] = useState<string | null>(null);
  useEffect(() => {
    let active = true;
    void Promise.all([readBrowserPreferences(), listBrowserAvailability()])
      .then(([prefs, availability]) => {
        if (active) {
          setPreferences(prefs);
          setBrowserAvailability(availability);
        }
      })
      .catch(() => { if (active) setBrowserNotice("Could not read your browser settings."); });
    return () => { active = false; };
  }, []);
  const savePreferences = async (settings: BrowserPreferences) => {
    setBrowserNotice(null);
    setBrowserSaving(true);
    try {
      setPreferences(await saveBrowserPreferences(settings));
      setBrowserNotice("Browser preferences saved.");
    } catch (error) {
      setBrowserNotice(commandErrorMessage(error, "Could not save those browser preferences."));
    } finally {
      setBrowserSaving(false);
    }
  };

  // M8A: call device pickers. Choices are a local preference (two devices in a
  // room have different hardware), announced so the live call swaps the device
  // through its existing sender instead of needing a restart.
  const [devices, setDevices] = useState<CallDeviceInventory | null>(null);
  const [devicePreferences, setDevicePreferences] = useState<CallDevicePreferences>(() =>
    readCallDevicePreferences(typeof window === "undefined" ? null : window.localStorage),
  );

  useEffect(() => {
    let cancelled = false;
    const load = () => {
      void enumerateCallDevices().then((inventory) => {
        if (!cancelled) {
          setDevices(inventory);
        }
      });
    };
    load();
    const runtimeNavigator = navigator as { mediaDevices?: MediaDevices };
    runtimeNavigator.mediaDevices?.addEventListener("devicechange", load);
    return () => {
      cancelled = true;
      runtimeNavigator.mediaDevices?.removeEventListener("devicechange", load);
    };
  }, []);

  const chooseDevice = (kind: CallDeviceKind, deviceId: string) => {
    const next: CallDevicePreferences =
      kind === "camera"
        ? { ...devicePreferences, cameraId: deviceId === "" ? null : deviceId }
        : { ...devicePreferences, microphoneId: deviceId === "" ? null : deviceId };
    setDevicePreferences(next);
    announceCallDevicePreferences(next);
  };

  // Display-name editing (General): the row is an inline text field that
  // saves on Enter / blur. Validation lives in the backend (1–40 chars); a
  // rejection surfaces inline rather than silently reverting.
  const [nameDraft, setNameDraft] = useState<string>(
    snapshot.participants[0]?.displayName ?? "You",
  );
  const [nameSaving, setNameSaving] = useState(false);
  const [nameError, setNameError] = useState<string | null>(null);
  // F9: re-sync the draft on the NAME VALUE, never on the participants array.
  // The backend emits a fresh array on every snapshot tick, so the old
  // `[snapshot.participants]` dependency re-ran constantly and overwrote
  // whatever the user was mid-way through typing. Depending on the derived
  // string means the draft only resets when the name genuinely changes.
  const backendDisplayName = snapshot.participants[0]?.displayName ?? "You";
  useEffect(() => {
    setNameDraft(backendDisplayName);
  }, [backendDisplayName]);

  const saveName = useCallback(() => {
    const trimmed = nameDraft.trim();
    if (trimmed.length === 0 || trimmed.length > 40) {
      setNameError("Name must be 1–40 characters.");
      return;
    }
    const currentName = snapshot.participants[0]?.displayName ?? "You";
    if (trimmed === currentName) {
      setNameError(null);
      return;
    }
    setNameSaving(true);
    setNameError(null);
    void setDisplayName(trimmed)
      .then((next) => {
        setNameSaving(false);
        onSnapshot?.(next);
      })
      .catch((error: unknown) => {
        // Failures reject now, so the error lives here. The old `else` branch
        // could only ever fire because a failed command resolved to null —
        // which is exactly the null-as-success bug: any *other* failure
        // (including a successful save) was indistinguishable from it.
        setNameSaving(false);
        setNameError(commandErrorMessage(error, "Could not save the name right now."));
      });
  }, [nameDraft, snapshot.participants, onSnapshot]);

  const [capabilities, setCapabilities] = useState<ProviderCapability[]>([]);
  const [providerMessages, setProviderMessages] = useState<Record<string, string>>({});
  const [providerBusy, setProviderBusy] = useState<string | null>(null);
  const providerAction = async (id: string, action: () => Promise<AppSnapshot>) => {
    setProviderBusy(id);
    try {
      const next = await action();
      onSnapshot?.(next);
      setProviderMessages((previous) => ({ ...previous, [id]: next.error ?? next.provider.state }));
    } catch (error) {
      setProviderMessages((previous) => ({
        ...previous,
        [id]:
          providerSessionErrorMessage(error) ??
          "Could not check this provider. Open it in your chosen browser and retry.",
      }));
    } finally {
      setProviderBusy(null);
    }
  };
  const [tailscale, setTailscale] = useState<TailscaleReadiness | null>(null);
  const [metadata, setMetadata] = useState<MetadataDisplay>(UNKNOWN_METADATA);
  const [exportedBundle, setExportedBundle] = useState<string | null>(null);
  // TMDB hero key: stored only in localStorage on this device.
  const [tmdbTokenSaved, setTmdbTokenSaved] = useState<boolean>(() =>
    getTmdbToken(window.localStorage).length > 0,
  );
  // Diagnostics for the last live fetch: distinguishes "key saved but
  // TMDB unreachable" (common: some ISPs block themoviedb.org) from a
  // working feed — read fresh whenever the row re-renders.
  const tmdbStatus = readTmdbStatus(window.localStorage);
  const tmdbLiveOk =
    tmdbStatus != null &&
    tmdbStatus.lastSuccessAtMs != null &&
    tmdbStatus.lastAttemptAtMs === tmdbStatus.lastSuccessAtMs;
  const [tmdbDialogOpen, setTmdbDialogOpen] = useState(false);
  const [tmdbDraft, setTmdbDraft] = useState("");
  const exportTimer = useRef<number | undefined>(undefined);

  const saveTmdbToken = () => {
    setTmdbToken(window.localStorage, tmdbDraft);
    clearTmdbCache(window.localStorage);
    setTmdbTokenSaved(tmdbDraft.trim().length > 0);
    setTmdbDialogOpen(false);
    setTmdbDraft("");
  };

  const clearTmdbToken = () => {
    setTmdbToken(window.localStorage, "");
    clearTmdbCache(window.localStorage);
    setTmdbTokenSaved(false);
  };

  useEffect(() => {
    let cancelled = false;
    void getProviderCapabilities().then((caps) => {
      if (!cancelled) setCapabilities(caps);
    });
    void getTailscaleReadiness().then((readiness) => {
      if (!cancelled) setTailscale(readiness);
    });
    void getAppMetadataInfo().then((info) => {
      if (!cancelled) {
        // The row labelled "App version" shows the real version — never the
        // app name. See settingsMetadata.ts for why this mapping is a tested
        // pure function rather than inline JSX.
        setMetadata(metadataDisplay(info));
      }
    });
    return () => {
      cancelled = true;
      window.clearTimeout(exportTimer.current);
    };
  }, []);

  // Diagnostics bundle export (§62): assembled locally from live snapshot +
  // metadata — nothing leaves the machine.
  const diagnosticBundle = useMemo(
    () =>
      JSON.stringify(
        {
          exportedAtUtcMs: Date.now(),
          app: metadata,
          network: snapshot.network,
          room: {
            role: snapshot.room.role,
            state: snapshot.sync.roomState,
            strictSync: snapshot.room.strictSync,
          },
          media: snapshot.media
            ? { filename: snapshot.media.filename, fileSize: snapshot.media.fileSize }
            : null,
          provider: snapshot.provider,
          call: {
            mode: snapshot.call.mode,
            status: snapshot.call.status,
            cameraTier: snapshot.call.camera.tier,
          },
        },
        null,
        2,
      ),
    [metadata, snapshot],
  );

  // §62 Export Diagnostic Bundle — saved locally via the browser File
  // System API when available; otherwise the bundle is copied to the
  // clipboard (still local-only, never uploaded).
  const exportBundle = () => {
    void (async () => {
      try {
        const picker = (
          window as unknown as {
            showSaveFilePicker?: (options: {
              suggestedName: string;
            }) => Promise<{
              createWritable: () => Promise<{
                write: (data: Blob) => Promise<void>;
                close: () => Promise<void>;
              }>;
            }>;
          }
        ).showSaveFilePicker;
        if (picker) {
          const handle = await picker({
            suggestedName: `movie-party-diagnostics-${new Date().toISOString().slice(0, 10)}.json`,
          });
          const writable = await handle.createWritable();
          await writable.write(new Blob([diagnosticBundle], { type: "application/json" }));
          await writable.close();
          setExportedBundle("Saved.");
        } else {
          await navigator.clipboard.writeText(diagnosticBundle);
          setExportedBundle("Copied to clipboard.");
        }
      } catch {
        setExportedBundle("Export cancelled or unavailable.");
      }
      exportTimer.current = window.setTimeout(() => {
        setExportedBundle(null);
      }, 2400);
    })();
  };

  return (
    <div
      className="relative w-full min-h-screen flex flex-col"
      data-testid="settings"
    >
      <div className="fixed inset-0 pointer-events-none">
        <SilkBackground variant="calm" />
      </div>
      <header className="relative z-10 flex items-center justify-between px-12 pt-8">
        <button
          type="button"
          onClick={onBack}
          className="flex items-center gap-2 mp-text-secondary hover:mp-text-fg transition text-sm tracking-wider"
          data-testid="settings-back-btn"
        >
          <ArrowLeft className="w-4 h-4" strokeWidth={1.6} /> Back
        </button>
        <StatusIndicator state="sync" label="Strict Sync" />
      </header>

      <main className="relative z-10 max-w-[1300px] w-full mx-auto mt-6 pb-20 flex-1 settings-layout">
        <nav aria-label="Settings sections" className="settings-nav">
          <h1 className="font-serif-display mp-text-fg text-4xl tracking-[-0.02em]">Settings</h1>
          <div className="mt-8 rounded-2xl border mp-border-rule mp-bg-wash p-2.5">
            <ul className="space-y-1">
            {SECTIONS.map((item) => (
              <li key={item.id}>
                <button
                  type="button"
                  onClick={() => {
                    setSection(item.id);
                  }}
                  aria-current={section === item.id ? "page" : undefined}
                  className={`w-full text-left px-4 py-2.5 rounded-lg text-sm transition ${
                    section === item.id
                      ? "mp-bg-wash mp-text-fg settings-section-selected"
                      : "mp-text-secondary hover:mp-text-fg hover:mp-bg-hover"
                  }`}
                >
                  {item.label}
                </button>
              </li>
            ))}
          </ul>
          </div>
        </nav>

        {/* Vertical partition between the nav and the content pane. */}
        <div className="settings-divider" aria-hidden="true" />

        <m.section
          key={section}
          initial={{ opacity: 0, y: 10 }}
          animate={{ opacity: 1, y: 0 }}
          transition={{ duration: 0.25 }}
          className="settings-content max-w-2xl"
        >
          <h2
            className="font-serif-display text-2xl mp-text-fg tracking-tight"
            data-testid={`settings-section-title-${section}`}
          >
            {SECTIONS.find((item) => item.id === section)?.label ?? "Settings"}
          </h2>
          <div className="mt-5 rounded-2xl border mp-border-rule mp-bg-wash px-6 py-5">
          {section === "general" ? (
            <div data-testid="settings-general">
              <Row label="Appearance" hint="Choose how Movie Party looks on this device.">
                <AppearanceChoice />
              </Row>
              <Row
                label="Display name"
                hint={
                  nameError ??
                  (nameSaving
                    ? "Saving…"
                    : "Your name is shown to your movie partner. 1–40 characters.")
                }
              >
                <form
                  onSubmit={(event) => {
                    event.preventDefault();
                    saveName();
                  }}
                  className="flex items-center justify-end gap-2"
                >
                  <input
                    type="text"
                    value={nameDraft}
                    maxLength={40}
                    aria-label="Display name"
                    aria-invalid={nameError != null}
                    data-testid="settings-display-name-input"
                    onChange={(event) => {
                      setNameDraft(event.target.value);
                    }}
                    onBlur={saveName}
                    onKeyDown={(event) => {
                      if (event.key === "Escape") {
                        setNameDraft(
                          snapshot.participants[0]?.displayName ?? "You",
                        );
                        setNameError(null);
                      }
                    }}
                    className="settings-name-input font-mono-mp"
                  />
                  <button
                    type="submit"
                    disabled={nameSaving}
                    data-testid="settings-display-name-save"
                    aria-label="Save display name"
                    className="settings-name-save"
                  >
                    Save
                  </button>
                </form>
              </Row>
              <Row label="Start Movie Party at login" hint="V1: off by default">
                Off
              </Row>
              <Row label="Notification preferences" hint="Reminders for scheduled preloads">
                System-managed
              </Row>
              <div className="pt-4 border-t mp-border-rule" data-testid="settings-tmdb">
                <Row
                  label="Trending posters (TMDB)"
                  hint={
                    !tmdbTokenSaved
                      ? bundledTmdbToken().length > 0
                        ? "A shared key ships with this build, so the Home hero fetches trending posters out of the box. Paste your own TMDB key (v3) or read access token only to override it on this device — for example if the shared key stops working."
                        : "Optional: paste your own TMDB API key (v3) or read access token to light the Home hero with trending posters. Without it, the built-in gradient wall shows. The key is stored on this device only."
                      : tmdbLiveOk
                        ? "Live feed working — the Home hero is showing TMDB's trending week."
                        : tmdbStatus?.lastError === "network"
                          ? "Your key is saved, but this device could not reach TMDB (network blocked/unreachable). The built-in wall shows in the meantime; posters appear once TMDB is reachable."
                          : "Your key is saved. The Home hero fetches trending posters when it can; the built-in wall shows otherwise."
                  }
                >
                  <button
                    type="button"
                    onClick={() => {
                      setTmdbDialogOpen(true);
                    }}
                    className="px-4 py-2 rounded-full text-[11px] tracking-[0.12em] uppercase border mp-border-border mp-text-secondary hover:mp-text-fg hover:mp-border-border transition"
                    data-testid="settings-tmdb-edit-btn"
                  >
                    {tmdbTokenSaved ? "Change key" : "Add key"}
                  </button>
                </Row>
                {tmdbTokenSaved ? (
                  <div className="flex items-center gap-3 pb-3">
                    <button
                      type="button"
                      onClick={() => {
                        clearTmdbToken();
                      }}
                      className="px-4 py-2 rounded-full text-[11px] tracking-[0.12em] uppercase border mp-border-border mp-text-secondary hover:mp-text-fg transition"
                      data-testid="settings-tmdb-clear-btn"
                    >
                      Remove key
                    </button>
                    <span className="text-xs mp-text-muted">
                      Falls back to the built-in wall — the app never requires TMDB.
                    </span>
                  </div>
                ) : null}
              </div>
            </div>
          ) : null}

          {section === "playback" ? (
            <div data-testid="settings-playback">
              <Row label="Preferred audio track" hint="Chosen per-title in the player" />
              <Row label="Default volume">
                {`${String(Math.round(snapshot.player.volume * 100))}%`}
              </Row>
              <Row label="10-second seek amount" hint="← / → in Cinema Mode">
                Enabled
              </Row>
              <Row
                label="Strict Sync"
                hint="Playback pauses for BOTH seats when either can't continue — this is the product (§56)"
              >
                <span className="mp-text-info">Always on</span>
              </Row>
              <div className="mt-6 border-t mp-border-rule pt-6">
                <PlaybackPersonalizationPanel />
              </div>
            </div>
          ) : null}

          {section === "network" ? (
            <div data-testid="settings-network">
              <Row label="Tailscale status">
                {tailscale ? tailscale.message : "Checking…"}
              </Row>
              <Row label="Transport">{snapshot.network.transport}</Row>
              <Row label="Path" hint="Advanced — shown in Diagnostics too">
                <span className="mp-text-muted text-xs">{snapshot.network.path}</span>
              </Row>
              <Row label="Connection diagnostics" hint="Host measures RTT on the live session">
                {snapshot.network.rttMs != null
                  ? `${String(snapshot.network.rttMs)} ms RTT`
                  : "—"}
              </Row>
            </div>
          ) : null}

          {section === "call" ? (
            <div data-testid="settings-call">
              <Row
                label="Camera device"
                hint="Camera stays off until you turn it on in the room."
              >
                <select
                  aria-label="Camera device"
                  className="mp-bg-wash border mp-border-rule rounded-lg px-2 py-1 text-sm mp-text-fg"
                  value={devicePreferences.cameraId ?? ""}
                  onChange={(event) => {
                    chooseDevice("camera", event.target.value);
                  }}
                >
                  <option value="">System default</option>
                  {(devices?.cameras ?? []).map((device, index) => (
                    <option key={device.deviceId} value={device.deviceId}>
                      {device.label || `Camera ${String(index + 1)}`}
                    </option>
                  ))}
                </select>
              </Row>
              <Row
                label="Microphone device"
                hint="Released while muted, so the OS indicator matches the UI"
              >
                <select
                  aria-label="Microphone device"
                  className="mp-bg-wash border mp-border-rule rounded-lg px-2 py-1 text-sm mp-text-fg"
                  value={devicePreferences.microphoneId ?? ""}
                  onChange={(event) => {
                    chooseDevice("microphone", event.target.value);
                  }}
                >
                  <option value="">System default</option>
                  {(devices?.microphones ?? []).map((device, index) => (
                    <option key={device.deviceId} value={device.deviceId}>
                      {device.label || `Microphone ${String(index + 1)}`}
                    </option>
                  ))}
                </select>
              </Row>
              {devices && !devices.available ? (
                <Row label="Device list" hint="Media devices are unavailable in this runtime">
                  Unavailable
                </Row>
              ) : null}
              <Row
                label="Duck movie while talking"
                hint={
                  snapshot.call.ducking?.supported === false
                    ? "Not available for this playback source (it has its own mixer)"
                    : "Lowers the movie volume while a conversation is audible"
                }
              >
                <button
                  type="button"
                  aria-label="Duck movie while talking"
                  aria-pressed={snapshot.call.ducking?.enabled ?? true}
                  className="mp-bg-wash border mp-border-rule rounded-lg px-3 py-1 text-sm mp-text-fg"
                  onClick={() => {
                    const wanted = !(snapshot.call.ducking?.enabled ?? true);
                    void setCallDucking(wanted)
                      .then((updated) => {
                        onSnapshot?.(updated);
                      })
                      .catch(() => undefined);
                  }}
                >
                  {snapshot.call.ducking?.enabled === false ? "Off" : "On"}
                </button>
              </Row>
              <Row label="Mirror self preview" hint="PiP view mirrors you, not the movie">
                On
              </Row>
              <Row
                label="Noise suppression"
                hint="Requested from the browser; a platform may ignore it"
              >
                Requested
              </Row>
            </div>
          ) : null}

          {section === "storage" ? (
            <div data-testid="settings-storage">
              <Row label="Cache location" hint="Managed by Movie Party; never the source file">
                App cache directory
              </Row>
              <Row label="Cache used">
                {snapshot.transfer
                  ? formatBytes(snapshot.transfer.bytesAvailable)
                  : "Nothing cached yet"}
              </Row>
              <Row
                label="Clearing cached copies"
                hint="Each party's downloaded copy is removed (or kept) by the post-party prompt. Movie Party has no bulk clear — a cached copy is only ever removed as part of that decision, never as a standalone action."
              >
                Per party
              </Row>
              <Row label="Post-party media policy" hint="Keep / Remove is asked per party (§52)">
                Ask every time
              </Row>
            </div>
          ) : null}

          {section === "providers" ? (
            <div data-testid="settings-providers" className="space-y-4">
              <p className="mp-text-secondary text-sm">Sign in on the provider’s site. Movie Party does not store your sign-in. Existing-browser setup is not proof that a title will play. Protected capture is unsupported.</p>
              {capabilities.map((capability) => {
                const id = capability.id;
                const choice = browserChoice(preferences, id);
                const confirmed = preferences.confirmedSetup[id] === choice;
                const live = snapshot.provider.providerId === id ? snapshot.provider.readiness : null;
                const label = preferences.connectionLabels[choice];
                const setup = live === "LOGIN_REQUIRED" ? "Sign-in may be required"
                  : live === "UNAVAILABLE" ? "Title unavailable on this account or region"
                  : confirmed ? "Sign-in confirmed by you" : "Sign-in not confirmed";
                return (
                  <article key={id} className="settings-provider-card rounded-xl border mp-border-rule mp-bg-wash"
                    data-testid={'provider-card-' + id}>
                    <header className="flex items-center justify-between">
                      <h3 className="text-base mp-text-fg">{capability.displayName}</h3>
                      <span className="mp-text-secondary text-xs">{id === "youtube" ? "Official player" : setup}</span>
                    </header>
                    {id !== "youtube" ? (
                      <label className="mp-browser-choice text-sm">
                        Browser {label ? '· ' + label : ""}
                        <select className="mp-form-field" value={preferences.overrides[id] ?? ""}
                          disabled={browserSaving} onChange={(event) => {
                            const value = event.target.value;
                            const overrides = value
                              ? { ...preferences.overrides, [id]: value as BrowserChoice }
                              : Object.fromEntries(Object.entries(preferences.overrides).filter(([key]) => key !== id));
                            void savePreferences({ ...preferences, overrides });
                          }}>
                          <option value="">Use default: {browserLabel(preferences.preferred)}</option>
                          {BROWSER_CHOICES.map(({ value, label }) => (
                            <option key={value} value={value} disabled={browserAvailability.some((entry) => entry.choice === value && !entry.installed)}>
                              {label}
                            </option>
                          ))}
                        </select>
                      </label>
                    ) : <p className="mp-text-secondary text-xs">Titles use the supported YouTube player when available.</p>}
                    <div className="mt-4 mp-equal-actions settings-provider-actions">
                      <CinemaButton variant="primary" size="settings" disabled={providerBusy != null}
                        onClick={() => { void providerAction(id, () => openProviderBrowser(id)); }}>
                        {confirmed ? "Open" : "Connect"}
                      </CinemaButton>
                      <CinemaButton variant="neutral" size="settings" icon={RotateCcw} iconPos="left"
                        disabled={providerBusy != null} onClick={() => {
                          void providerAction(id, () => checkProviderStatus(id));
                        }}>{PROVIDER_RECHECK_LABEL}</CinemaButton>
                    </div>
                    {providerMessages[id] && <p role="status" className="mt-3 text-sm mp-text-fg">{providerMessages[id]}</p>}
                    {id !== "youtube" && (
                      <details className="mp-provider-options">
                        <summary>Account setup options</summary>
                        <CinemaButton size="settings" variant="neutral" disabled={browserSaving}
                          onClick={() => {
                            void savePreferences({ ...preferences, confirmedSetup: { ...preferences.confirmedSetup, [id]: choice } });
                          }}>I signed in on this browser</CinemaButton>
                        <CinemaButton size="settings" variant="ghost" disabled={!confirmed || browserSaving}
                          onClick={() => {
                            const confirmedSetup = Object.fromEntries(Object.entries(preferences.confirmedSetup).filter(([key]) => key !== id));
                            void savePreferences({ ...preferences, confirmedSetup });
                          }}>Clear setup confirmation</CinemaButton>
                        {choice === "managed" ? (
                          <ProviderSessionReset providerId={id} name={capability.displayName} onSnapshot={onSnapshot} />
                        ) : <p className="mp-text-secondary text-xs">To switch accounts, use the browser or provider’s own controls. To disconnect the extension, go to Browser setup.</p>}
                      </details>
                    )}
                  </article>
                );
              })}
              {browserNotice && <p role="status">{browserNotice}</p>}
            </div>
          ) : null}

          {section === "browser" ? (
            <div data-testid="settings-browser">
              <CompanionSettings preferences={preferences} availability={browserAvailability} saving={browserSaving}
                onPreferences={(next) => { void savePreferences(next); }} />
              {browserNotice && <p role="status">{browserNotice}</p>}
            </div>
          ) : null}
          {section === "phone" ? <div data-testid="settings-phone"><MobileCompanionSettings /></div> : null}

          {section === "privacy" ? (
            <div data-testid="settings-privacy">
              <Row label="Ghost Mode" hint="Ctrl/Cmd + Shift + M — hides social surfaces">
                {snapshot.ghostMode ? "Active" : "Off"}
              </Row>
              <Row label="Privacy Mode" hint="Ctrl/Cmd + Shift + P — camera/mic off for both">
                {snapshot.privacyMode ? "Active" : "Off"}
              </Row>
              <Row label="Chat retention" hint="Chats live only for this party (§34–36)">
                Per-party
              </Row>
              <Row label="Diagnostic log retention" hint="Technical details stay on this device">
                Local only
              </Row>
              <Row
                label="Where your data lives"
                hint="Media, chats, schedules, and diagnostics never leave your devices"
              >
                Peer-to-peer, local-first
              </Row>
              <Row
                label="Provider credentials"
                hint="Sign-ins stay inside each device’s chosen browser; Movie Party does not read them"
              >
                Never stored by Movie Party
              </Row>
              <Row
                label="Telemetry"
                hint="No usage data is collected, transmitted, or sold"
              >
                None
              </Row>
            </div>
          ) : null}

          {section === "diagnostics" ? (
            <div data-testid="settings-diagnostics">
              <Row label="App version">{metadata.appVersion}</Row>
              <Row label="Credits"><StreamingCredits /></Row>
              <Row label="Build" hint="Commit this binary was built from">
                <span className="font-mono text-xs">{metadata.build}</span>
              </Row>
              <Row label="Protocol version" hint="Wire compatibility (ADR-0001)">
                {metadata.protocol}
              </Row>
              <Row label="Tailscale path">
                <span className="mp-text-muted text-xs">{snapshot.network.path}</span>
              </Row>
              <Row label="Peer RTT">
                {snapshot.network.rttMs != null
                  ? `${String(snapshot.network.rttMs)} ms`
                  : "—"}
              </Row>
              <Row label="Debug HUD" hint="Alt+D during any session — shows live drift, RTT, buffer and corrections">
                Toggle on/off
              </Row>
              <Row label="Export diagnostic bundle" hint="Saved locally as JSON">
                <span className="flex items-center gap-3">
                  {exportedBundle ? (
                    <span className="text-xs mp-text-success">{exportedBundle}</span>
                  ) : null}
                  <CinemaButton
                    variant="neutral"
                    icon={Download}
                    iconPos="left"
                    onClick={() => {
                      exportBundle();
                    }}
                  >
                    Export
                  </CinemaButton>
                </span>
              </Row>
            </div>
          ) : null}
          </div>
        </m.section>
      </main>

      {tmdbDialogOpen ? (
        <div
          className="fixed inset-0 z-50 flex items-center justify-center p-6 mp-overlay-bg backdrop-blur-[2px]"
          role="dialog"
          aria-label="TMDB key"
          data-testid="settings-tmdb-dialog"
        >
          <div className="relative w-[min(560px,92vw)] rounded-2xl mp-bg-surface border mp-border-rule shadow-2xl p-6">
            <h3 className="font-serif-display text-xl mp-text-fg">Trending posters (TMDB)</h3>
            <p className="mt-3 text-sm mp-text-secondary leading-relaxed">
              {bundledTmdbToken().length > 0
                ? "This build already ships a shared key, so posters work out of the box. Paste a key ONLY to override the shared one on this device — e.g. if it stops working. Create a free one at themoviedb.org → Settings → API. Stored on this device only; never included in invites or sync data."
                : "Paste your own TMDB API key (v3) or read access token. Create a free one at themoviedb.org → Settings → API. It is stored on this device only and never included in invites or sync data."}
            </p>
            <input
              type="password"
              value={tmdbDraft}
              onChange={(event) => {
                setTmdbDraft(event.target.value);
              }}
              placeholder="Your TMDB key or read access token"
              className="mt-4 w-full mp-bg-canvas border mp-border-border rounded-lg px-3.5 py-2.5 text-sm mp-text-fg placeholder:mp-text-muted focus:outline-none focus:mp-border-info font-mono-mp"
              data-testid="settings-tmdb-input"
              aria-label="TMDB key"
            />
            <p className="mt-3 text-xs mp-text-muted leading-relaxed">
              The Home hero shows trending titles with the required TMDB attribution. If TMDB is
              unreachable, the built-in poster wall shows instead — the app never depends on it.
            </p>
            <div className="mt-5 flex items-center justify-end gap-3">
              <button
                type="button"
                onClick={() => {
                  setTmdbDialogOpen(false);
                  setTmdbDraft("");
                }}
                className="px-4 py-2.5 rounded-full text-xs tracking-[0.12em] uppercase mp-text-secondary hover:mp-text-fg transition"
                data-testid="settings-tmdb-cancel-btn"
              >
                Cancel
              </button>
              <button
                type="button"
                disabled={tmdbDraft.trim().length === 0}
                onClick={() => {
                  saveTmdbToken();
                }}
                className="px-5 py-2.5 rounded-full text-xs tracking-[0.12em] uppercase border mp-border-accent mp-bg-accent-wash mp-text-fg disabled:opacity-40 disabled:cursor-not-allowed transition"
                data-testid="settings-tmdb-save-btn"
              >
                Save key
              </button>
            </div>
          </div>
        </div>
      ) : null}
    </div>
  );
}

import { useEffect, useRef, useState } from "react";
import {
  newCompanionCode, startCompanion, getCompanionStatus, stopCompanion, unlinkCompanion,
  removeCompanionHost, type CompanionStatus,
} from "../backend/appRuntime";
import {
  BROWSER_CHOICES, browserLabel, registerChosenCompanionHost,
  type BrowserAvailability, type BrowserChoice, type BrowserPreferences,
} from "../backend/browserPreferences";
import { CinemaButton } from "../components/mp/CinemaButton";
import { companionCapabilityLines, usablePairingCode } from "../providers/companionState";

type Props = {
  preferences: BrowserPreferences;
  availability: BrowserAvailability[];
  saving: boolean;
  onPreferences: (preferences: BrowserPreferences) => void;
};

const messages: Record<NonNullable<CompanionStatus["connectionState"]>, string> = {
  idle: "Not connected. Start pairing when the extension is installed.",
  waiting: "Waiting for the extension to pair.",
  expired: "The pairing code expired. Get a new code and try again.",
  paired: "Browser paired. Select the provider tab in its extension popup.",
  connected: "Connected to the selected tab. This is not proof of sign-in or playback.",
  disconnected: "The selected tab stopped responding. Reopen it and select it again.",
  permissionDenied: "This site is not accessible to the extension. Check the browser’s site access.",
};

export function CompanionSettings({ preferences, availability, saving, onPreferences }: Props) {
  const [status, setStatus] = useState<CompanionStatus | null>(null);
  const [statusUnavailable, setStatusUnavailable] = useState(false);
  const [extensionId, setExtensionId] = useState("");
  const [installedPath, setInstalledPath] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  // Even epochs are idle; a mutation owns the intervening odd epoch.
  // An older poll cannot overwrite the result of pairing or unlinking.
  const operation = useRef(0);
  const [notice, setNotice] = useState<string | null>(null);
  const [label, setLabel] = useState("");
  const preferred = preferences.preferred;
  const canRegister = preferred === "chrome" || preferred === "edge";
  const available = availability.find((entry) => entry.choice === preferred);

  useEffect(() => {
    let active = true;
    let timer: number | undefined;
    async function check() {
      const epoch = operation.current;
      const current = () => active && operation.current === epoch;
      try {
        if (epoch % 2 !== 0) return;
        const next = await getCompanionStatus();
        if (current()) { setStatus(next); setStatusUnavailable(false); }
      } catch {
        if (current()) { setStatus(null); setStatusUnavailable(true); }
      } finally {
        if (active) timer = window.setTimeout(() => { void check(); }, 1400);
      }
    }
    void check();
    return () => {
      active = false;
      window.clearTimeout(timer);
    };
  }, []);

  const run = async (action: (() => Promise<CompanionStatus>) | (() => Promise<void>)) => {
    if (operation.current % 2 !== 0) return;
    operation.current++;
    setBusy(true);
    setNotice(null);
    try {
      const next = await action();
      if (typeof next === "object") { setStatus(next); setStatusUnavailable(false); }
    } catch (reason) {
      setNotice(reason instanceof Error ? reason.message : String(reason));
    } finally {
      operation.current++;
      setBusy(false);
    }
  };
  const code = status ? usablePairingCode(status) : null;
  const phase = status?.connectionState ?? (status?.paired ? "paired" : status?.listening ? "waiting" : "idle");

  return (
    <section className="companion-settings" aria-label="Existing browser companion">
      <label className="mp-browser-choice">
        Preferred browser for compatible optional playback
        <select className="mp-form-field" value={preferred} disabled={saving || busy} onChange={(event) => {
          setLabel("");
          setInstalledPath(null);
          onPreferences({ ...preferences, preferred: event.target.value as BrowserChoice });
        }}>
          {BROWSER_CHOICES.map(({ value, label }) => (
            <option key={value} value={value} disabled={availability.some((entry) => entry.choice === value && !entry.installed)}>
              {label}{availability.some((entry) => entry.choice === value && !entry.installed) ? " — unavailable" : ""}
            </option>
          ))}
        </select>
      </label>
      <label><input type="checkbox" checked={preferences.allowOfficialWindow === true} disabled={saving || busy}
        onChange={(event) => { onPreferences({ ...preferences, allowOfficialWindow: event.target.checked }); }} /> Allow separate official title windows</label>
      <p>Cinema is preferred. Changing settings never opens a window.</p>
      {preferred === "managed" ? (
        <p>If an already verified public YouTube video cannot play in Cinema, the room may offer a separate managed Chromium window. No extension is needed for that fallback.</p>
      ) : (
        <>
          <p>A paired extension does not make a site eligible for synchronized playback. Browser-only services remain manual.</p>
          {preferred === "safari" && <p>Safari’s companion is wired in source; the signed build, pairing and real playback have not been verified.</p>}
          {available && !available.installed && <p role="alert">{browserLabel(preferred)} is not installed or is unavailable here.</p>}
          <ol className="mp-browser-steps">
            <li><strong>Install or enable the extension.</strong> {preferred === "safari"
              ? "Safari requires a separate, signed Movie Party companion app. The desktop installer does not include it."
              : "In your chosen browser profile, load the Movie Party Companion extension from its unpacked folder. Movie Party never installs the browser extension by itself."}</li>
            <li><strong>Connect.</strong> Start pairing in Movie Party, then type its code in the extension popup.</li>
            <li><strong>Allow the intended site.</strong> Open the provider, allow this site in the browser, and choose that tab in the popup.</li>
          </ol>
          <p>Pairing only connects the extension locally. Sign in separately on the provider’s own page.</p>
          <p role="status">{status ? messages[phase] : statusUnavailable
            ? "Could not check the local companion. Retrying…" : "Checking the local companion…"}</p>
          {status?.paired && status.browser && <p>Paired browser: {status.browser}. One pairing at a time.</p>}
          {code && <p className="companion-code">Pairing code: <strong>{code}</strong></p>}
          <div className="companion-actions">
            {!status?.listening ? (
              <CinemaButton size="settings" disabled={busy || !status || available?.installed === false}
                onClick={() => { void run(startCompanion); }}>Start pairing</CinemaButton>
            ) : (
              <>
                {!status.paired && <CinemaButton size="settings" disabled={busy}
                  onClick={() => { void run(newCompanionCode); }}>Get a new code</CinemaButton>}
                {status.paired && <CinemaButton size="settings" variant="ghost" disabled={busy} onClick={() => {
                  void run(unlinkCompanion);
                }}>Unlink browser</CinemaButton>}
                <CinemaButton size="settings" variant="ghost" disabled={busy}
                  onClick={() => { void run(stopCompanion); }}>Turn off pairing</CinemaButton>
              </>
            )}
          </div>
          {preferred === "safari" && <p role="note">Safari is not release-verified. If you cannot enable the separate extension, choose Chrome, Edge, or managed Chromium instead.</p>}
          <label className="mp-browser-choice">
            Connection label (optional)
            <input className="mp-input" maxLength={48} placeholder={preferences.connectionLabels[preferred] ?? "For example, my movie profile"}
              value={label} onChange={(event) => { setLabel(event.target.value); }} />
          </label>
          <CinemaButton size="settings" variant="neutral" disabled={saving} onClick={() => {
            const next = label.trim();
            const labels = next
              ? { ...preferences.connectionLabels, [preferred]: next }
              : Object.fromEntries(Object.entries(preferences.connectionLabels).filter(([key]) => key !== preferred));
            onPreferences({ ...preferences, connectionLabels: labels });
          }}>Save connection label</CinemaButton>
          <p>Movie Party does not list browser profiles or accounts. The label is just a reminder for the profile you paired.</p>
        </>
      )}
      {canRegister && (
        <details className="companion-install">
          <summary>Advanced: register the Chrome or Edge local host</summary>
          <p>Paste the unpacked extension ID. Removing this host unlinks only this browser; the extension stays installed.</p>
          <label htmlFor="companion-extension-id">Extension ID</label>
          <input id="companion-extension-id" value={extensionId} onChange={(event) => { setExtensionId(event.target.value); }} />
          <div className="companion-actions">
            <CinemaButton size="settings" disabled={busy || !/^[a-p]{32}$/.test(extensionId.trim())}
              onClick={() => { void run(async () => { setInstalledPath(await registerChosenCompanionHost(preferred, extensionId.trim())); return undefined; }); }}>
              Register in {preferred === "chrome" ? "Chrome" : "Edge"}
            </CinemaButton>
            <CinemaButton size="settings" variant="ghost" disabled={busy} onClick={() => {
              void run(async () => { await removeCompanionHost(preferred); setInstalledPath(null); });
            }}>Remove selected host</CinemaButton>
          </div>
          {installedPath && <p role="status">Host registered. Reload the extension. Manifest: {installedPath}</p>}
        </details>
      )}
      {status?.listening && <details><summary>What the extension can do</summary><ul>
        {companionCapabilityLines(status).map((line) => <li key={line}>{line}</li>)}
      </ul></details>}
      {status?.error && <p role="alert">{status.guidance ?? status.error}</p>}
      {notice && <p role="alert">{notice}</p>}
    </section>
  );
}

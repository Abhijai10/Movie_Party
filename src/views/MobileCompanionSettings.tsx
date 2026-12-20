import { useCallback, useEffect, useRef, useState } from "react";
import {
  getMobileStatus,
  mobilePairingQr,
  newMobileCode,
  revokeMobileDevice,
  setMobileDeviceCapabilities,
  startMobileRemote,
  stopMobileRemote,
  type MobileCapability,
  type MobileStatus,
} from "../backend/appRuntime";
import { CinemaButton } from "../components/mp/CinemaButton";
import {
  MOBILE_CAPABILITIES,
  MOBILE_CAPABILITY_LABELS,
  canAddDevice,
  deviceCapabilityList,
  deviceLine,
  groupedPairingCode,
  mobileHeadline,
  mobileUrlLine,
  pairingClock,
  pairingSecondsLeft,
} from "../mobile/mobileRemoteState";

/**
 * Settings › Phone remote.
 *
 * The phone remote is off until someone turns it on here. Everything this panel
 * shows is what the desktop's own server reports: the Tailscale address it
 * bound, the code that is live, and the phones that may issue commands. Nothing
 * about a phone's permission is editable from the phone.
 */
export function MobileCompanionSettings() {
  const [status, setStatus] = useState<MobileStatus | null>(null);
  const [qr, setQr] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const [notice, setNotice] = useState<string | null>(null);
  const [loadError, setLoadError] = useState<string | null>(null);
  const [expires, setExpires] = useState(0);
  const [clock, setClock] = useState(Date.now);
  const live = useRef(false);
  const actionPending = useRef(false);
  const loadId = useRef(0);

  const load = useCallback(async (next?: MobileStatus) => {
    const id = ++loadId.current;
    try {
      const value = next ?? (await getMobileStatus());
      if (!live.current || id !== loadId.current || (!next && actionPending.current)) return;
      const now = Date.now();
      setStatus(value);
      setClock(now);
      setExpires(now + (pairingSecondsLeft(value) ?? 0) * 1000);
      setLoadError(null);
    } catch (reason: unknown) {
      if (live.current && id === loadId.current) {
        setLoadError(reason instanceof Error ? reason.message : String(reason));
      }
    }
  }, []);

  const run = useCallback(async (action: () => Promise<MobileStatus>) => {
    if (actionPending.current) return;
    actionPending.current = true;
    ++loadId.current;
    setBusy(true);
    setNotice(null);
    try {
      await load(await action());
    } catch (reason: unknown) {
      if (live.current) setNotice(reason instanceof Error ? reason.message : String(reason));
    } finally {
      actionPending.current = false;
      if (live.current) setBusy(false);
    }
  }, [load]);

  useEffect(() => {
    live.current = true;
    void load();
    let tick = 0;
    const timer = window.setInterval(() => {
      setClock(Date.now());
      if (++tick % 4 === 0 && !actionPending.current) void load();
    }, 1_000);
    return () => {
      live.current = false;
      window.clearInterval(timer);
    };
  }, [load]);

  useEffect(() => {
    setQr(null);
    if (!status?.url) return;
    let active = true;
    void mobilePairingQr().then((svg) => {
      if (active) setQr(svg);
    }).catch(() => undefined);
    return () => { active = false; };
  }, [status?.url]);

  const seconds = Math.max(0, Math.ceil((expires - clock) / 1000));
  const code = seconds > 0 ? groupedPairingCode(status?.pairingCode) : null;
  const url = mobileUrlLine(status);
  const devices = status?.devices ?? [];

  if (loadError && !status) {
    return (
      <section className="mobile-remote" aria-label="Phone remote">
        <p role="alert">
          Couldn’t read the phone remote: {loadError}. Reopen Movie Party if it continues.
        </p>
      </section>
    );
  }

  if (!status) {
    return (
      <section className="mobile-remote" aria-label="Phone remote">
        <p role="status">Reading the phone remote's state…</p>
        <div className="mobile-remote__skeleton" aria-hidden="true" />
      </section>
    );
  }

  return (
    <section className="mobile-remote" aria-label="Phone remote" data-testid="mobile-remote">
      <h3 className="mobile-remote__title">Control this laptop from your phone.</h3>
      <p>Movies play on the laptop. Connect both devices to Tailscale.</p>
      <p role="status" data-testid="mobile-remote-headline">
        {mobileHeadline(status)}
      </p>

      {status.error && (
        <p role="alert" className="mobile-remote__error">
          {status.error}
        </p>
      )}
      {notice && (
        <p role="status">
          {notice}
        </p>
      )}

      <div className="mobile-remote__actions">
        {status.enabled ? (
          <CinemaButton size="settings"
            variant="neutral"
            disabled={busy}
            onClick={() => {
              void run(() => stopMobileRemote());
            }}
          >
            Turn remote off
          </CinemaButton>
        ) : (
          <CinemaButton size="settings" disabled={busy} onClick={() => void run(() => startMobileRemote())}>
            Start remote
          </CinemaButton>
        )}
        {status.enabled && (
          <CinemaButton size="settings"
            variant="neutral"
            disabled={busy || !canAddDevice(status)}
            onClick={() => void run(() => newMobileCode())}
          >
            New code
          </CinemaButton>
        )}
      </div>

      {status.enabled && !canAddDevice(status) && (
        <p className="mobile-remote__note">
          {status.maxDevices} phones already have access. Remove one before pairing another.
        </p>
      )}

      {url && (
        <div>
          <p className="mobile-remote__url">{url}</p>
          <CinemaButton variant="neutral" size="settings"
            onClick={() => {
              void (async () => {
                try {
                  await navigator.clipboard.writeText(status.url ?? "");
                  setNotice("Private link copied.");
                } catch { setNotice("Copy the address shown above."); }
              })();
            }}>
            Copy private link
          </CinemaButton>
          {qr && <div className="mobile-remote__qr" role="img"
            aria-label="QR code for the private phone remote link"
            dangerouslySetInnerHTML={{ __html: qr }} />}
        </div>
      )}

      {code && (
        <div className="mobile-remote__pair" data-testid="mobile-remote-code">
          <p className="mobile-remote__code">{code}</p>
          <p className="mobile-remote__note">
            Scan or open the private link and enter this code. Expires in {pairingClock(seconds)}.
          </p>

        </div>
      )}

      <h4 className="mobile-remote__subtitle">Phones with access</h4>
      {devices.length === 0 ? (
        <p className="mobile-remote__empty" data-testid="mobile-remote-empty">
          No phone is paired.
        </p>
      ) : (
        <ul className="mobile-remote__devices">
          {devices.map((device) => (
            <li key={device.deviceId} className="mobile-remote__device">
              <div className="mobile-remote__device-head">
                <strong>{device.name}</strong>
                <span className="mobile-remote__device-line" data-online={device.online}>
                  {deviceLine(device, Date.now())}
                </span>
              </div>
              <p className="mobile-remote__capabilities">{deviceCapabilityList(device)}</p>
              <div className="mobile-remote__toggles">
                {MOBILE_CAPABILITIES.map((capability) => {
                  const granted = device.capabilities.includes(capability);
                  return (
                    <label key={capability} className="mobile-remote__toggle">
                      <input
                        type="checkbox"
                        checked={granted}
                        disabled={busy}
                        onChange={(event) => {
                          const next: MobileCapability[] = event.target.checked
                            ? [...device.capabilities, capability]
                            : device.capabilities.filter((entry) => entry !== capability);
                          if (!next.includes("viewRoom")) next.push("viewRoom");
                          void run(() =>
                            setMobileDeviceCapabilities(device.deviceId, next),
                          );
                        }}
                      />
                      <span>{MOBILE_CAPABILITY_LABELS[capability]}</span>
                    </label>
                  );
                })}
              </div>
              <CinemaButton size="settings"
                variant="neutral"
                disabled={busy}
                onClick={() => void run(() => revokeMobileDevice(device.deviceId))}
              >
                Remove access
              </CinemaButton>
            </li>
          ))}
        </ul>
      )}

      <p className="mobile-remote__note">
        The phone page covers the controls you reach for on the sofa: room status, play, pause,
        seek, chat, reactions, the shared watchlist and the next scheduled film. Watching the
        film on the phone itself is not part of this remote.
      </p>
    </section>
  );
}

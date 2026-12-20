import { useCallback, useEffect, useMemo, useState } from "react";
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
  mobileSubline,
  mobileUrlLine,
  pairingClock,
  pairingSecondsLeft,
} from "../mobile/mobileRemoteState";

/**
 * Settings › Mobile companion.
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

  const load = useCallback(async (next?: MobileStatus) => {
    try {
      const value = next ?? (await getMobileStatus());
      setStatus(value);
      setLoadError(null);
      if (value.url) {
        const svg = await mobilePairingQr();
        setQr(svg);
      } else {
        setQr(null);
      }
    } catch (reason: unknown) {
      setLoadError(reason instanceof Error ? reason.message : String(reason));
    }
  }, []);

  const run = useCallback(
    async (action: () => Promise<MobileStatus>) => {
      setBusy(true);
      setNotice(null);
      try {
        await load(await action());
      } catch (reason: unknown) {
        setNotice(reason instanceof Error ? reason.message : String(reason));
        await load();
      } finally {
        setBusy(false);
      }
    },
    [load],
  );

  useEffect(() => {
    // An object flag: the cleanup runs in another closure, so a plain `let`
    // would be narrowed to `true` here and lint would rightly complain.
    const guard = { active: true };
    void (async () => {
      try {
        const value = await getMobileStatus();
        if (guard.active) await load(value);
      } catch (reason: unknown) {
        if (guard.active) {
          setLoadError(reason instanceof Error ? reason.message : String(reason));
        }
      }
    })();
    return () => {
      guard.active = false;
    };
  }, [load]);

  const code = groupedPairingCode(status?.pairingCode ?? null);
  const seconds = pairingSecondsLeft(status);
  const url = mobileUrlLine(status);
  const devices = useMemo(() => status?.devices ?? [], [status]);

  if (loadError && !status) {
    return (
      <section className="mobile-remote" aria-label="Mobile companion">
        <p role="alert">
          The phone remote's status could not be read: {loadError}. This is the desktop
          backend, not Tailscale — reopen Movie Party if it keeps happening.
        </p>
      </section>
    );
  }

  if (!status) {
    return (
      <section className="mobile-remote" aria-label="Mobile companion">
        <p role="status">Reading the phone remote's state…</p>
        <div className="mobile-remote__skeleton" aria-hidden="true" />
      </section>
    );
  }

  return (
    <section className="mobile-remote" aria-label="Mobile companion" data-testid="mobile-remote">
      <h3 className="mobile-remote__title">Mobile companion</h3>
      <p role="status" data-testid="mobile-remote-headline">
        {mobileHeadline(status)}
      </p>
      <p>{mobileSubline(status)}</p>

      {status.error && (
        <p role="alert" className="mobile-remote__error">
          {status.error}
        </p>
      )}
      {notice && (
        <p role="alert" className="mobile-remote__error">
          {notice}
        </p>
      )}

      <div className="mobile-remote__actions">
        {status.enabled ? (
          <CinemaButton size="settings"
            variant="neutral"
            disabled={busy}
            onClick={() => {
              setQr(null);
              void run(() => stopMobileRemote());
            }}
          >
            Turn the phone remote off
          </CinemaButton>
        ) : (
          <CinemaButton size="settings" disabled={busy} onClick={() => void run(() => startMobileRemote())}>
            Pair a phone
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

      {url && <p className="mobile-remote__url">{url}</p>}

      {code && (
        <div className="mobile-remote__pair" data-testid="mobile-remote-code">
          <p className="mobile-remote__code">{code}</p>
          <p className="mobile-remote__note">
            Single use. Expires in {pairingClock(seconds)}. Only a phone on your tailnet can
            reach this address.
          </p>
          {qr && (
            <div
              className="mobile-remote__qr"
              aria-label="QR code for the phone remote address"
              dangerouslySetInnerHTML={{ __html: qr }}
            />
          )}
        </div>
      )}

      <h4 className="mobile-remote__subtitle">Phones with access</h4>
      {devices.length === 0 ? (
        <p className="mobile-remote__empty" data-testid="mobile-remote-empty">
          No phone is paired. A paired phone can pause, chat and react — never take over as
          host.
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

// Test-only IPC fixture for Settings › Mobile companion. Never imported by the
// production entry point.
//
// The real section asks the Tauri backend, so it cannot render in a plain
// browser. This harness answers the same commands with the state the M14 work
// added: the remote on, a live code, and two phones — one connected, one that
// has lost playback control — so the code, the QR, the permission toggles and
// the removal button can be looked at at phone and desktop widths.
import { createRoot } from "react-dom/client";
import { MotionProvider } from "../components/mp/MotionProvider";
import { mockIPC } from "@tauri-apps/api/mocks";
import { MobileCompanionSettings } from "../views/MobileCompanionSettings";
import type { MobileStatus } from "../backend/appRuntime";
import "../styles.css";

const now = Date.now();

const status: MobileStatus = {
  enabled: true,
  address: "100.101.102.103",
  port: 47820,
  url: "http://100.101.102.103:47820/",
  pairingCode: "483921",
  pairingSecondsLeft: 214,
  devices: [
    {
      deviceId: "dev-living-room",
      name: "Living room phone",
      platform: "iOS",
      capabilities: ["viewRoom", "controlPlayback", "sendChat", "react", "watchlist"],
      createdAtMs: now - 86_400_000,
      lastSeenAtMs: now - 3_000,
      online: true,
    },
    {
      deviceId: "dev-kitchen",
      name: "Kitchen iPad",
      platform: "Android",
      capabilities: ["viewRoom", "sendChat"],
      createdAtMs: now - 172_800_000,
      lastSeenAtMs: now - 7_200_000,
      online: false,
    },
  ],
  protocolVersion: 1,
  maxDevices: 8,
  error: null,
};

const qr =
  '<svg xmlns="http://www.w3.org/2000/svg" viewBox="0 0 21 21" shape-rendering="crispEdges">' +
  '<rect width="21" height="21" fill="#f4f1fa"/>' +
  '<path fill="#0d0b14" d="M0 0h7v7H0zM14 0h7v7h-7zM0 14h7v7H0zM2 2h3v3H2zM16 2h3v3h-3zM2 16h3v3H2zM9 9h3v3H9zM13 13h3v3h-3zM9 14h2v2H9zM14 9h2v2h-2z"/>' +
  "</svg>";

mockIPC((command, payload) => {
  if (command === "mobile_status") return status;
  if (command === "mobile_start") return status;
  if (command === "mobile_stop") {
    return { ...status, enabled: false, url: null, address: null, pairingCode: null };
  }
  if (command === "mobile_new_code") return status;
  if (command === "mobile_pairing_qr") return qr;
  if (command === "mobile_revoke_device") {
    const deviceId = (payload as { deviceId?: string } | undefined)?.deviceId;
    return {
      ...status,
      devices: status.devices.filter((device) => device.deviceId !== deviceId),
    };
  }
  if (command === "mobile_set_device_capabilities") {
    const args = payload as {
      deviceId: string;
      capabilities: MobileStatus["devices"][0]["capabilities"];
    };
    return {
      ...status,
      devices: status.devices.map((device) =>
        device.deviceId === args.deviceId
          ? { ...device, capabilities: args.capabilities }
          : device,
      ),
    };
  }
  return null;
});

const rootElement = document.getElementById("root");
if (!rootElement) throw new Error("mobile fixture: no #root element");
createRoot(rootElement).render(
  <MotionProvider>
    <main style={{ padding: "24px", maxWidth: "760px", overflowY: "auto", height: "100%" }}>
      <h1>Settings</h1>
      <MobileCompanionSettings />
    </main>
  </MotionProvider>,
);

import { describe, expect, it } from "vitest";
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
  relativeSeen,
} from "./mobileRemoteState";
import type { MobileStatus } from "../backend/appRuntime";

const base: MobileStatus = {
  enabled: true,
  address: "100.101.102.103",
  port: 47820,
  url: "http://100.101.102.103:47820/",
  pairingCode: "483921",
  pairingSecondsLeft: 214,
  devices: [],
  protocolVersion: 2,
  maxDevices: 8,
  error: null,
};

const phone = {
  deviceId: "dev-1",
  name: "Living room phone",
  platform: "iOS",
  capabilities: ["viewRoom", "sendChat"] as MobileStatus["devices"][0]["capabilities"],
  createdAtMs: 0,
  lastSeenAtMs: 1_000,
  online: true,
};

describe("mobile remote wording", () => {
  it("groups a six-digit code the way it is typed on a phone", () => {
    expect(groupedPairingCode("483921")).toBe("483 921");
    expect(groupedPairingCode("483 921")).toBe("483 921");
    expect(groupedPairingCode("48392")).toBeNull();
    expect(groupedPairingCode(null)).toBeNull();
  });

  it("names the state the person is actually in", () => {
    expect(mobileHeadline(null)).toContain("Reading");
    expect(mobileHeadline({ ...base, enabled: false })).toContain("Off");
    expect(mobileHeadline(base)).toContain("One code");
    expect(mobileHeadline({ ...base, pairingCode: null, pairingSecondsLeft: null })).toContain(
      "No code is open",
    );
    expect(mobileHeadline({ ...base, enabled: false, error: "MP-MOB-002 Tailscale is not connected" })).toContain("could not start");
    expect(mobileHeadline({ ...base, url: null, error: "Waiting" })).toContain("Waiting");
  });

  it("never promises a cloud or a host takeover", () => {
    const off = mobileSubline({ ...base, enabled: false });
    expect(off).toContain("Tailscale");
    expect(off).toContain("never become the host");
    expect(mobileSubline({ ...base, enabled: false, error: "no tailnet" })).toContain(
      "Connect Tailscale",
    );
    expect(mobileSubline(base)).toContain("Nothing is reachable from the public internet");
    expect(mobileSubline({ ...base, devices: [phone] })).toContain("applied here");
  });

  it("shows the address only when the server is listening", () => {
    expect(mobileUrlLine(base)).toBe("Phone address: http://100.101.102.103:47820/");
    expect(mobileUrlLine({ ...base, url: null })).toBeNull();
    expect(mobileUrlLine(null)).toBeNull();
  });

  it("counts the code down and formats it as m:ss", () => {
    expect(pairingSecondsLeft(base)).toBe(214);
    expect(pairingClock(214)).toBe("3:34");
    expect(pairingClock(9)).toBe("0:09");
    expect(pairingClock(null)).toBe("");
    expect(pairingSecondsLeft({ ...base, pairingSecondsLeft: -5 })).toBe(0);
    expect(pairingSecondsLeft({ ...base, pairingCode: null })).toBeNull();
  });

  it("describes a phone without inventing a connection", () => {
    const now = 1_000 + 5_000;
    expect(deviceLine(phone, now)).toBe("iOS · Connected now");
    expect(deviceLine({ ...phone, online: false, lastSeenAtMs: now - 7_200_000 }, now)).toBe(
      "iOS · Seen 2 h ago",
    );
    expect(relativeSeen(now - 20_000, now)).toBe("just now");
    expect(relativeSeen(now - 300_000, now)).toBe("5 min ago");
    expect(relativeSeen(now - 172_800_000, now)).toBe("2 d ago");
  });

  it("lists the permissions a phone holds, in plain words", () => {
    expect(deviceCapabilityList(phone)).toBe("See the room, Send chat");
    expect(deviceCapabilityList({ ...phone, capabilities: [] })).toBe("No permissions");
    expect(MOBILE_CAPABILITIES.map((entry) => MOBILE_CAPABILITY_LABELS[entry])).toEqual([
      "Play and pause",
      "Send chat",
      "Send reactions",
      "Change the watchlist",
      "Answer or cancel planned watches",
    ]);
  });

  it("stops offering a new code at the device limit", () => {
    expect(canAddDevice(base)).toBe(true);
    expect(canAddDevice({ ...base, enabled: false })).toBe(false);
    expect(canAddDevice({ ...base, url: null })).toBe(false);
    const full = { ...base, devices: Array.from({ length: base.maxDevices }, () => phone) };
    expect(canAddDevice(full)).toBe(false);
  });
});

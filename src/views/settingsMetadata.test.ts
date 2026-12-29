import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { metadataDisplay, safeDiagnostic, UNKNOWN_METADATA } from "./settingsMetadata";
import { providerRoomSnapshot } from "../test-ui/room-fixture-state";
import type { AppMetadataInfo, AppSnapshot } from "../backend/appRuntime";
import {
  DEFAULT_PERSONALIZATION,
  DEFAULT_SUBTITLE_STYLE,
  adaptiveAllowed,
  clampSubtitleStyle,
  parsePersonalization,
  subtitleZoneFraction,
} from "../playback/personalization";

/**
 * Regression guard for the Settings "App version" defect: the row used to
 * render `info.appName`, so it displayed the application *name* under a label
 * that promises a version. These tests fail if that mapping ever comes back.
 */

const REAL: AppMetadataInfo = {
  appName: "Movie Party",
  appVersion: "0.9.9",
  gitSha: "70b05dff1234",
  protocolMajor: 1,
  protocolMinor: 0,
};

describe("settings metadata rows", () => {
  it("shows the application version, not the application name", () => {
    const display = metadataDisplay(REAL);

    expect(display.appVersion).toBe("0.9.9");
    expect(display.appVersion).not.toBe(REAL.appName);
  });

  it("formats the protocol version from its two numeric parts", () => {
    expect(metadataDisplay(REAL).protocol).toBe("V1.0");
    expect(
      metadataDisplay({ ...REAL, protocolMajor: 2, protocolMinor: 3 }).protocol,
    ).toBe("V2.3");
  });

  it("shows the commit the binary was built from", () => {
    expect(metadataDisplay(REAL).build).toBe("70b05dff1234");
    expect(metadataDisplay(null).build).toBe("—");
    expect(
      metadataDisplay({ ...REAL, gitSha: "" }).build,
      "an empty commit must not render as a blank cell",
    ).toBe("—");
  });

  const full = "70b05dff1234" + "a".repeat(28);
  const exact = (targetOs = "macos", targetArch = "aarch64", route = "system-curl"): AppMetadataInfo => ({
    ...REAL, sourceSha:full, buildIdentity:`MP_BUILD_IDENTITY_V1|${full}|${REAL.appVersion}|1.0|`,
    buildQualification:`MP_BUILD_QUALIFICATION_V1|${full}|${REAL.appVersion}|release|${route}|tracked-clean-source|`,
    targetOs, targetArch,
  });
  it("shows consistent exact local source and target, without claiming publisher or package trust", () => {
    const mac = metadataDisplay(exact());
    expect(mac.sourceCommit).toBe(full);
    expect(mac.target).toBe("macOS ARM64 portable app");
    expect(mac.qualification).toContain("package trust not checked");
    expect(mac.expectedArtifact).toBe("Movie-Party-v0.9.9-70b05dff1234-macos-aarch64.app.zip");
    const win = metadataDisplay(exact("windows","x86_64","legacy-cli"));
    expect(win.target).toBe("Windows x64 installer");
    expect(win.expectedArtifact).toBe("Movie-Party-v0.9.9-70b05dff1234-windows-x64-setup.exe");
    const older = metadataDisplay(REAL);
    expect(older.sourceCommit).toBe("Not reported");
    expect(older.qualification).toBe("Not reported by this build");
    expect(older.expectedArtifact).toBeNull();
  });
  it("never treats conflicting, developer, unattested or wrong-platform markers as an expected release artifact", () => {
    const good = exact();
    for (const input of [
      {...good, buildQualification:good.buildQualification!.replace("|release|", "|developer|")},
      {...good, buildQualification:good.buildQualification!.replace("|system-curl|", "|w2-developer-candidate|")},
      {...good, buildQualification:good.buildQualification!.replace("|tracked-clean-source|", "|unattested-source|")},
      {...good, buildQualification:good.buildQualification!.replace("|system-curl|", "|legacy-cli|")},
      {...good, targetArch:"x86_64"}, {...good, gitSha:"deadbeef"}, {...good, sourceSha:"b".repeat(40)},
      {...good, buildIdentity:"wrong"}, {...good, protocolMinor:2}, {...good, buildQualification:"garbage"},
    ]) {
      const view = metadataDisplay(input);
      expect(view.expectedArtifact).toBeNull();
      expect(view.qualification).not.toContain("reviewed source reported");
    }
    const settings = readFileSync(new URL("./SettingsView.tsx",import.meta.url), "utf8");
    expect(settings).toContain("Verify a manual update or recover a prior build");
    expect(settings).toContain("Movie Party does not download, replace or install itself");
    expect(settings).toContain("Never restore an old copy over upgraded data");
  });

  it("falls back to the placeholder when the backend did not answer", () => {
    expect(metadataDisplay(null)).toEqual(UNKNOWN_METADATA);
    expect(metadataDisplay(null).appVersion).toBe("—");
  });

  it("never renders an empty version row", () => {
    expect(metadataDisplay(REAL).appVersion.length).toBeGreaterThan(0);
    expect(metadataDisplay(null).appVersion.length).toBeGreaterThan(0);
  });
});

/**
 * M15: the Playback panel's contract.
 *
 * SettingsView is not renderable without a live Tauri app, and the panel's
 * behaviour lives in Rust (commands, gate, refusals). What can be pinned here
 * is the wiring: the panel is mounted with the room's own adapter and playback
 * state, it talks to the real commands rather than local state, adaptive
 * quality is offered only when the measurement gate opened it, and the
 * device-side preferences are the same defaults the Rust side uses.
 */
describe("playback personalisation wiring", () => {
  const read = (path: string) => readFileSync(new URL(path, import.meta.url), "utf8");

  it("mounts the panel without frontend-supplied trust: the runtime owns role, adapter and lifecycle", () => {
    const settings = read("./SettingsView.tsx");
    expect(settings).toContain('from "../components/mp/PlaybackPersonalizationPanel"');
    expect(settings).toContain("<PlaybackPersonalizationPanel />");
    expect(settings).not.toContain("adapter={snapshot.playback.adapter}");
    expect(settings).not.toContain('playing={snapshot.playback.lifecycle === "playing"}');
    const panel = read("../components/mp/PlaybackPersonalizationPanel.tsx");
    expect(panel).toContain("notePlaybackAdvancedSource");
  });

  it("drives the real commands instead of keeping state to itself", () => {
    const panel = read("../components/mp/PlaybackPersonalizationPanel.tsx");
    for (const command of [
      "getPlaybackAdvancedSnapshot",
      "setPlaybackQualityMode",
      "setPlaybackQualityTier",
      "setPlaybackSubtitleStyle",
      "setPlaybackPictureInPicture",
      "grantPlaybackShare",
      "revokePlaybackShare",
      "runPlaybackMeasurement",
    ]) {
      expect(panel).toContain(command);
    }
    const backend = read("../backend/appRuntime.ts");
    for (const command of [
      "playback_advanced_snapshot",
      "set_playback_quality_mode",
      "set_playback_subtitle_style",
      "set_playback_picture_in_picture",
      "grant_playback_share",
      "revoke_playback_share",
      "run_playback_measurement",
    ]) {
      expect(backend).toContain(command);
    }
  });

  it("offers adaptive quality only when the measurement gate opened it", () => {
    expect(adaptiveAllowed([{ mode: "adaptiveQuality", enabledByDefault: false }])).toBe(false);
    expect(adaptiveAllowed([{ mode: "adaptiveQuality", enabledByDefault: true }])).toBe(true);
    const panel = read("../components/mp/PlaybackPersonalizationPanel.tsx");
    expect(panel).toContain("disabled={busy || !adaptiveOpen}");
    expect(panel).toContain("off until measured");
  });

  it("defaults to original quality and clamps what it stores", () => {
    expect(DEFAULT_PERSONALIZATION.qualityMode).toBe("original");
    expect(clampSubtitleStyle({ ...DEFAULT_SUBTITLE_STYLE, fontScale: 9 }).fontScale).toBe(2);
    expect(parsePersonalization("{broken")).toEqual(DEFAULT_PERSONALIZATION);
  });

  it("reserves no chat zone while nothing is showing", () => {
    expect(subtitleZoneFraction(false, 2)).toBe(0);
    expect(subtitleZoneFraction(true, 1)).toBeCloseTo(0.15, 5);
  });
});


describe("M41F local diagnostic export allowlist",()=>{
  it("retains safe technical identity and status but removes raw private-shaped fields",()=>{
    const state=structuredClone(providerRoomSnapshot);
    state.network.path="Listening on 192.0.2.44:9911";
    state.provider.url="https://fixture.invalid/private?token=PRIVATE_TOKEN";
    state.provider.state="PRIVATE_TITLE";
    state.media={filename:"/isolated/PRIVATE_FILENAME",fileSize:12345} as NonNullable<AppSnapshot["media"]>;
    state.callSignals=[{signalType:"OFFER",data:"PRIVATE_SDP",createdHostTimeUs:1}];
    state.chat=[{id:"PRIVATE_ID",sender:"PRIVATE_NAME",body:"PRIVATE_CHAT",createdHostTimeUs:1}];
    const exported=safeDiagnostic(metadataDisplay(REAL),state);
    const json=JSON.stringify(exported);
    for(const marker of ["PRIVATE_","fixture.invalid","192.0.2.44","9911"])expect(json).not.toContain(marker);
    expect(exported.app.appVersion).toBe(REAL.appVersion);
    expect(exported.network.path).toBe("listening");
    expect(exported.media).toEqual({fileSize:12345});
    expect(exported.provider.readiness).toBe("LOGIN_REQUIRED");
  });
});

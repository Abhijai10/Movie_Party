import type { AppMetadataInfo, AppSnapshot } from "../backend/appRuntime";

/**
 * The Settings → Diagnostics metadata rows, as a pure mapping the UI can be
 * tested on.
 *
 * ## The defect this exists to prevent
 *
 * The "App version" row rendered `info.appName`, because `app_metadata()`
 * carried no version field and the view reached for the nearest string. The row
 * therefore showed the application *name* ("Movie Party") under the label
 * "App version" — which silently invalidated every manual beta step that asked a
 * tester to "confirm the version shown in Settings".
 *
 * ## Why this is a pure function
 *
 * The repo has no DOM test environment (`vitest` runs in `node`; there is no
 * `@testing-library/react` or `jsdom`), so a component cannot be rendered in a
 * test. Every UI decision of this kind is extracted into a pure function and
 * tested directly — see `cinemaEndState.ts`, `reconnectLatchAfter`,
 * `cinemaDockInteractionClass`. This follows that pattern.
 */

/** What the Settings rows show before the backend answers. */
export type MetadataDisplay = {
  appVersion: string;
  build: string;
  protocol: string;
  sourceCommit: string;
  qualification: string;
  target: string;
  expectedArtifact: string | null;
};

/** The placeholder shown until (or unless) the backend answers. */
export const UNKNOWN_METADATA: MetadataDisplay = {
  appVersion: "—",
  build: "—",
  protocol: "—",
  sourceCommit: "Not reported",
  qualification: "Not reported by this build",
  target: "Not reported by this build",
  expectedArtifact: null,
};

/**
 * Map the backend's app metadata onto the two Settings rows.
 *
 * `appVersion` is taken from the metadata's own version field — never from
 * `appName`. A null answer (the command failed) falls back to the placeholder
 * rather than inventing a version.
 */
export function metadataDisplay(info: AppMetadataInfo | null): MetadataDisplay {
  if (info == null) {
    return UNKNOWN_METADATA;
  }
  const appVersion = typeof info.appVersion === "string" && info.appVersion.length > 0 ? info.appVersion : "—";
  const version = /^\d+\.\d+\.\d+$/.test(appVersion) ? appVersion : null;
  const source = typeof info.sourceSha === "string" && /^[0-9a-f]{40}$/.test(info.sourceSha) ? info.sourceSha : null;
  const protocolNumber = Number.isInteger(info.protocolMajor) && info.protocolMajor >= 0
    && Number.isInteger(info.protocolMinor) && info.protocolMinor >= 0 ? `${info.protocolMajor}.${info.protocolMinor}` : null;
  const platform = info.targetOs === "macos" && info.targetArch === "aarch64" ? "macos-aarch64"
    : info.targetOs === "windows" && info.targetArch === "x86_64" ? "windows-x64" : null;
  const target = platform === "macos-aarch64" ? "macOS ARM64 portable app"
    : platform === "windows-x64" ? "Windows x64 installer"
    : info.targetOs || info.targetArch ? "Not an assessed release target" : UNKNOWN_METADATA.target;
  let qualification = UNKNOWN_METADATA.qualification;
  if (info.buildQualification != null) {
    const fields = typeof info.buildQualification === "string" ? info.buildQualification.split("|") : [];
    const [marker, mSource, mVersion, profile, route, authority, end] = fields;
    const expectedRoute = platform === "macos-aarch64" ? "system-curl" : platform === "windows-x64" ? "legacy-cli" : null;
    const identity = source && version && protocolNumber ? `MP_BUILD_IDENTITY_V1|${source}|${version}|${protocolNumber}|` : null;
    const valid = fields.length === 7 && marker === "MP_BUILD_QUALIFICATION_V1" && end === ""
      && identity != null && info.buildIdentity === identity && mSource === source && mVersion === version
      && typeof info.gitSha === "string" && /^[0-9a-f]{7,40}$/.test(info.gitSha) && source?.startsWith(info.gitSha)
      && typeof profile === "string" && ["release", "developer"].includes(profile)
      && typeof route === "string" && ["system-curl", "legacy-cli", "w2-developer-candidate", "unsupported"].includes(route)
      && typeof authority === "string" && ["tracked-clean-source", "unattested-source"].includes(authority);
    if (!valid) qualification = "Conflicting or unverified build metadata";
    else if (profile === "developer" || route === "w2-developer-candidate") qualification = "Developer-only build; not release-qualified";
    else if (route !== expectedRoute) qualification = "Unsupported or conflicting target / transport";
    else if (authority !== "tracked-clean-source") qualification = "Release profile without reviewed source authority";
    else qualification = "Release profile and reviewed source reported; package trust not checked";
  }
  // Exact current-build *name* only, never a download offer or proof the file
  // exists. A signed complete manifest still has to bind the actual bytes.
  const expectedArtifact = qualification === "Release profile and reviewed source reported; package trust not checked" && platform && version && source
    ? `Movie-Party-v${version}-${source.slice(0, 12)}-${platform}${platform === "macos-aarch64" ? ".app.zip" : "-setup.exe"}` : null;
  return {
    appVersion,
    build: typeof info.gitSha === "string" && info.gitSha.length > 0 ? info.gitSha : "—",
    protocol: protocolNumber == null ? "—" : `V${protocolNumber}`,
    sourceCommit: source ?? UNKNOWN_METADATA.sourceCommit,
    qualification,
    target,
    expectedArtifact,
  };
}


/** Technical export only: no source names/URLs, addresses, private identities,
 * arbitrary provider state, SDP, credentials or account data. */
export function safeDiagnostic(metadata: MetadataDisplay, snapshot: AppSnapshot) {
  const known = (value: string, allowed: string) => allowed.split(" ").includes(value) ? value : "unknown";
  const path = snapshot.network.path.toLowerCase();
  return {
    exportedAtUtcMs: Date.now(),
    app: {
      appVersion: /^\d+\.\d+\.\d+$/.test(metadata.appVersion) ? metadata.appVersion : "unknown",
      build: /^[a-f0-9]{7,40}$/i.test(metadata.build) ? metadata.build : "unknown",
      protocol: /^V\d+\.\d+$/.test(metadata.protocol) ? metadata.protocol : "unknown",
    },
    network: {
      transport: known(snapshot.network.transport, "QUIC"),
      path: path.startsWith("listening on ") ? "listening" : path.includes("relay") ? "relay"
        : path.includes("direct") ? "direct" : path.includes("authenticated") ? "authenticated"
        : path.includes("reconnect") || path.includes("revalidat") ? "recovering"
        : snapshot.network.connected ? "connected" : "disconnected",
      goodputBps: snapshot.network.goodputBps,
      rttMs: snapshot.network.rttMs,
      connected: snapshot.network.connected,
    },
    room: {
      role: known(snapshot.room.role,"HOST GUEST"),
      state: known(snapshot.sync.roomState,"CREATED WAITINGFORGUEST LOBBY PREPARING READYCHECK PLAYING PAUSING PAUSED SEEKING BUFFERING RECONNECTING ENDED ERROR"),
      strictSync: snapshot.room.strictSync,
    },
    media: snapshot.media ? { fileSize: snapshot.media.fileSize } : null,
    provider: {
      mode: known(snapshot.provider.mode,"LOCAL_PERFECT PROVIDER_SYNC PROVIDER_SHARED GENERIC_LINK DIRECT_VIDEO MANUAL_WEBSITE"),
      readiness: known(snapshot.provider.readiness,"NOT_STARTED LAUNCHING LOGIN_REQUIRED READY NAVIGATING PLAYBACK_READY ACCESS_RESTRICTED UNAVAILABLE ERROR"),
      manualSync: snapshot.provider.manualSync,
    },
    call: {
      mode: known(snapshot.call.mode,"OFF VOICE_ONLY VIDEO_VOICE"),
      status: known(snapshot.call.status,"connecting connected degraded reconnecting unavailable ended"),
      cameraTier: known(snapshot.call.camera.tier,"A B C D"),
    },
  };
}

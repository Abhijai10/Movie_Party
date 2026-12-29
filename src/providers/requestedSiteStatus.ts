/** Native static route status; no request or permission is inferred by the renderer. */
export const requestedSiteCopy = {
  officialVideoLinkRequired: { label:"Official video link required", detail:"Check an eligible public YouTube video by its exact link in Cinema. This homepage has not been checked for title access or playback." },
  manualWebsiteOnly: { label:"Manual website only", detail:"Use the separate manual website room for an authorized title. Each viewer checks access; no automatic sign-in or synchronization." },
  publisherIntegrationUnavailable: { label:"Publisher integration unavailable", detail:"An authorized publisher player and supported integration are required. This homepage is not enabled for Cinema." },
  unverifiedOrigin: { label:"Unverified origin", detail:"Interactive browsing is disabled until the operator/player and network isolation are verified. A saved homepage grants no access; authorized direct links are checked separately." },
} as const;
export type RequestedSiteRoute = keyof typeof requestedSiteCopy;
export type RequestedSiteRow = { homepage: string; route: RequestedSiteRoute; contacted: false; inCinemaEnabled: false };
export function requestedSiteRows(raw: unknown): RequestedSiteRow[] {
  if (!Array.isArray(raw) || raw.length > 24) throw Error("Invalid local website list.");
  const seen = new Set<string>();
  return raw.map(value => {
    if (!value || typeof value !== "object") throw Error("Invalid local website status.");
    const v = value as Record<string, unknown>;
    if (Object.keys(v).sort().join(",") !== "contacted,homepage,inCinemaEnabled,route" || typeof v.homepage !== "string" || !/^https:\/\/[a-z0-9.-]{1,253}$/.test(v.homepage) || seen.has(v.homepage)
      || typeof v.route !== "string" || !Object.prototype.hasOwnProperty.call(requestedSiteCopy, v.route)
      || v.contacted !== false || v.inCinemaEnabled !== false) throw Error("Invalid local website authority.");
    seen.add(v.homepage);
    return { homepage:v.homepage, route:v.route as RequestedSiteRoute, contacted:false, inCinemaEnabled:false };
  });
}

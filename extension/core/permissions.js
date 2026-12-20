// Everything the extension is allowed to look at, in one place.

// Mirrors `providers::content::provider_page`. A tab on any other host is
// invisible to the companion: not read, not reported, not stored.
export const PROVIDER_HOSTS = Object.freeze([
  "youtube.com",
  "www.youtube.com",
  "m.youtube.com",
  "youtu.be",
  "netflix.com",
  "www.netflix.com",
  "primevideo.com",
  "www.primevideo.com",
  "amazon.com",
  "www.amazon.com",
  "hotstar.com",
  "www.hotstar.com",
  "jiocinema.com",
  "www.jiocinema.com",
]);

/**
 * True only for an HTTPS provider page with no credentials and no custom port.
 * Hosts are compared exactly, so `netflix.com.evil.test` never qualifies.
 */
export function isProviderUrl(raw) {
  if (typeof raw !== "string" || raw.length === 0 || raw.length > 4096) return false;
  let url;
  try {
    url = new URL(raw);
  } catch {
    return false;
  }
  return (
    url.protocol === "https:" &&
    url.username === "" &&
    url.password === "" &&
    url.port === "" &&
    PROVIDER_HOSTS.includes(url.hostname)
  );
}

/** Keep only public title selectors. Never send credentials, fragments, or unrelated query values. */
export function publicProviderUrl(raw) {
  if (!isProviderUrl(raw)) return null;
  const url = new URL(raw);
  const allowed = url.hostname.includes("youtu") ? ["v", "list"]
    : url.hostname.endsWith("netflix.com") ? ["ep", "v"]
    : url.hostname.endsWith("primevideo.com") || url.hostname.endsWith("amazon.com") ? ["eid"] : [];
  for (const name of [...url.searchParams.keys()]) {
    const values = url.searchParams.getAll(name);
    if (!allowed.includes(name) || values.length !== 1 || !/^[a-zA-Z0-9_-]{1,96}$/.test(values[0])) {
      url.searchParams.delete(name);
    }
  }
  url.hash = "";
  return url.href;
}

/** The smallest set of permissions that can do this job. */
export const REQUIRED_PERMISSIONS = Object.freeze({
  permissions: ["activeTab", "scripting", "storage", "nativeMessaging"],
  hostPermissions: PROVIDER_HOSTS.filter((host) => host.includes("."))
    .map((host) => `https://${host}/*`)
    .filter((pattern, index, all) => all.indexOf(pattern) === index),
});

export function redactUrl(raw) {
  if (!isProviderUrl(raw)) return "off-allowlist";
  const url = new URL(raw);
  return `${url.host}${url.pathname}`;
}

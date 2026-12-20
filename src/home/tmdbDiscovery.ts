import { browserStorage, resolveTmdbToken, type TmdbStorage } from "./tmdbFeed";
import { fetchTmdb } from "./tmdbSearch";

export type MediaKind = "movie" | "tv";
export type DiscoveryTitle = { id: number; kind: MediaKind; title: string; year: string | null; poster: string | null };
const categories = ["flatrate", "free", "ads", "rent", "buy"] as const;
export type OfferKind = (typeof categories)[number];
export const offerLabels: Record<OfferKind, string> = {
  flatrate: "Subscription", free: "Free", ads: "Ad-supported", rent: "Rental", buy: "Purchase",
};
type Adapter = "netflix" | "prime" | "jiohotstar" | "youtube";
export type Offer = { id: number; name: string; kind: OfferKind; adapter: Adapter | null };
export type Availability = { region: string; offers: Offer[]; listing: string | null };
export type Lookup<T> =
  | { status: "ok" | "stale"; data: T }
  | { status: "missing-key" | "offline" | "limited" | "unauthorized" | "unavailable" | "cancelled" };
type Options = { signal?: AbortSignal; storage?: TmdbStorage | null; fetchImpl?: typeof fetch; now?: () => number };
type CacheValue = { at: number; data: DiscoveryTitle[] | Availability };
const cache = new Map<string, CacheValue>();
const FRESH_MS = 15 * 60_000;
const STALE_MS = 24 * 60 * 60_000;
const REGION_KEY = "mp_watch_region";

export const watchRegions = "ADAEAFAGAIALAMAOAQARASATAUAWAXAZBABBBDBEBFBGBHBIBJBLBMBNBOBQBRBSBTBVBWBYBZCACCCDCFCGCHCICKCLCMCNCOCRCUCVCWCXCYCZDEDJDKDMDODZECEEEGEHERESETFIFJFKFMFOFRGAGBGDGEGFGGGHGIGLGMGNGPGQGRGSGTGUGWGYHKHMHNHRHTHUIDIEILIMINIOIQIRISITJEJMJOJPKEKGKHKIKMKNKPKRKWKYKZLALBLCLILKLRLSLTLULVLYMAMCMDMEMFMGMHMKMLMMMNMOMPMQMRMSMTMUMVMWMXMYMZNANCNENFNGNINLNONPNRNUNZOMPAPEPFPGPHPKPLPMPNPRPSPTPWPYQARERORSRURWSASBSCSDSESGSHSISJSKSLSMSNSOSRSSSTSVSXSYSZTCTDTFTGTHTJTKTLTMTNTOTRTTTVTWTZUAUGUMUSUYUZVAVCVEVGVIVNVUWFWSYEYTZAZMZW".match(/../g) ?? [];
const regionSet = new Set(watchRegions);
export function readWatchRegion(storage = browserStorage()): string {
  try {
    const value = storage?.getItem(REGION_KEY) ?? "";
    return regionSet.has(value) ? value : "";
  } catch { return ""; }
}
export function rememberWatchRegion(region: string, storage = browserStorage()): void {
  if (!regionSet.has(region)) return;
  try { storage?.setItem(REGION_KEY, region); } catch { /* usable for this session */ }
}

function record(raw: unknown): Record<string, unknown> {
  return raw != null && typeof raw === "object" ? (raw as Record<string, unknown>) : {};
}
function idOf(raw: unknown): number | null {
  return typeof raw === "number" && Number.isSafeInteger(raw) && raw > 0 && raw <= 2_147_483_647 ? raw : null;
}
function text(raw: unknown): string {
  return typeof raw === "string" ? raw.trim().slice(0, 220) : "";
}

export function mapDiscovery(payload: unknown): DiscoveryTitle[] | null {
  const rows = record(payload).results;
  if (!Array.isArray(rows)) return null;
  const choices = new Map<string, DiscoveryTitle>();
  for (const raw of rows) {
    const row = record(raw);
    const kind = row.media_type;
    if ((kind !== "movie" && kind !== "tv") || row.adult === true) continue;
    const id = idOf(row.id);
    const title = text(kind === "movie" ? row.title : row.name);
    if (id == null || !title) continue;
    const date = text(kind === "movie" ? row.release_date : row.first_air_date);
    const poster = text(row.poster_path);
    const key = kind + ":" + String(id);
    if (!choices.has(key)) choices.set(key, {
      id, kind, title, year: /^\d{4}-/.test(date) ? date.slice(0, 4) : null,
      poster: /^\/[A-Za-z0-9_-]+\.(jpg|png|webp)$/.test(poster)
        ? "https://image.tmdb.org/t/p/w342" + poster : null,
    });
    if (choices.size >= 12) break;
  }
  return [...choices.values()];
}

/** Only known provider IDs and exact brands; channels and similarly named services stay unlinked. */
export function supportedOffer(id: number, name: string, region: string): Adapter | null {
  const brand = name.normalize("NFKC").toLowerCase().replace(/\s+/g, " ").trim();
  if ((id === 8 || id === 1796) && /^netflix( basic with ads| standard with ads)?$/.test(brand)) return "netflix";
  if ((id === 9 || id === 119) && /^(amazon )?prime video$/.test(brand)) return "prime";
  if (region === "IN" && (id === 122 || id === 2336) && /^(jiohotstar|hotstar|disney\+ hotstar)$/.test(brand)) return "jiohotstar";
  if (id === 192 && brand === "youtube") return "youtube";
  return null;
}

export function mapAvailability(payload: unknown, region: string): Availability | null {
  const results = record(payload).results;
  if (typeof results !== "object" || results === null || Array.isArray(results)) return null;
  const row = record(record(results)[region]);
  const offers: Offer[] = [];
  for (const kind of categories) {
    const matches = row[kind];
    if (!Array.isArray(matches)) continue;
    const seen = new Set<number>();
    for (const raw of matches.slice(0, 35)) {
      const item = record(raw);
      const id = idOf(item.provider_id);
      const name = text(item.provider_name);
      if (id == null || !name || seen.has(id)) continue;
      seen.add(id);
      offers.push({ id, name, kind, adapter: supportedOffer(id, name, region) });
    }
  }
  let listing: string | null = null;
  try {
    const url = new URL(text(row.link));
    if (url.origin === "https://www.themoviedb.org" && !url.username && !url.password
      && /^\/(movie|tv)\/[A-Za-z0-9_-]+\/watch\/?$/.test(url.pathname)) {
      url.hash = "";
      url.search = "";
      url.searchParams.set("locale", region);
      listing = url.href;
    }
  } catch { /* data is not a checkout or playback link */ }
  return { region, offers, listing };
}

async function lookup<T extends CacheValue["data"]>(
  path: string, key: string, map: (payload: unknown) => T | null, options: Options,
): Promise<Lookup<T>> {
  const token = resolveTmdbToken(options.storage === undefined ? browserStorage() : options.storage);
  if (options.signal?.aborted) return { status: "cancelled" };
  const at = options.now?.() ?? Date.now();
  const current = cache.get(key);
  if (current && at >= current.at && at - current.at < FRESH_MS)
    return { status: "ok", data: current.data as T };
  const fail = (status: "missing-key" | "offline" | "limited" | "unauthorized" | "unavailable"): Lookup<T> =>
    current && at >= current.at && at - current.at < STALE_MS ? { status: "stale", data: current.data as T } : { status };
  if (!token) return fail("missing-key");
  const controller = new AbortController();
  const cancel = () => { controller.abort(); };
  const timer = setTimeout(cancel, 5_000);
  options.signal?.addEventListener("abort", cancel, { once: true });
  try {
    const response = await fetchTmdb(path, token, controller.signal, options.fetchImpl ?? fetch);
    if (options.signal?.aborted) return { status: "cancelled" };
    if (!response.ok) return fail(response.status === 429 ? "limited"
      : response.status === 401 || response.status === 403 ? "unauthorized" : "unavailable");
    const data = map(await response.json());
    if (options.signal?.aborted) return { status: "cancelled" };
    if (data == null) return fail("unavailable");
    // Memory only: no credentials, provider sessions, playback URLs, or profile information.
    if (cache.size >= 48 && !cache.has(key)) {
      const oldest = cache.keys().next().value;
      if (oldest !== undefined) cache.delete(oldest);
    }
    cache.set(key, { at, data });
    return { status: "ok", data };
  } catch {
    return options.signal?.aborted ? { status: "cancelled" } : fail("offline");
  } finally {
    clearTimeout(timer);
    options.signal?.removeEventListener("abort", cancel);
  }
}

export function searchDiscovery(query: string, options: Options = {}): Promise<Lookup<DiscoveryTitle[]>> {
  const value = query.trim().slice(0, 120);
  if (value.length < 2) return Promise.resolve({ status: "ok", data: [] });
  const params = new URLSearchParams({ query: value, include_adult: "false", language: "en-US" });
  return lookup("search/multi?" + params.toString(), "q:" + value.toLowerCase(), mapDiscovery, options);
}
export function discoveryAvailability(
  title: Pick<DiscoveryTitle, "kind" | "id">, region: string, options: Options = {},
): Promise<Lookup<Availability>> {
  if (!regionSet.has(region) || idOf(title.id) == null)
    return Promise.resolve({ status: "unavailable" });
  const path = title.kind + "/" + String(title.id) + "/watch/providers";
  return lookup(path, region + ":" + path, (payload) => mapAvailability(payload, region), options);
}

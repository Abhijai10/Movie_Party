import { browserStorage, resolveTmdbToken, type TmdbStorage } from "./tmdbFeed";
import { fetchTmdb } from "./tmdbSearch";

export type MediaKind = "movie" | "tv";
export type DiscoveryTitle = { id: number; kind: MediaKind; title: string; year: string | null; poster: string | null };
export type DiscoveryEpisode = { kind: "episode"; seriesId: number; id: number; season: number; episode: number; title: string };
type CatalogSource = Pick<DiscoveryTitle, "kind" | "id"> | DiscoveryEpisode;

const categories = ["flatrate", "free", "ads", "rent", "buy"] as const;
export type OfferKind = (typeof categories)[number];
export const offerLabels: Record<OfferKind, string> = {
  flatrate: "Subscription", free: "Free", ads: "Ad-supported", rent: "Rental", buy: "Purchase",
};
type Adapter = "netflix" | "prime" | "jiohotstar" | "youtube";
export type Offer = { id: number; name: string; kind: OfferKind; adapter: Adapter | null };
export type Availability = { region: string; offers: Offer[]; listing: string | null; scope: "movie" | "series" | "season" | null };
export const offerKey = (offer: Offer) => `${offer.kind}:${String(offer.id)}`;

export function rankConnectedOffers(
  offers: Offer[], services: readonly { id: string; connectionState?: string }[],
): Offer[] {
  const connected = new Set(services.filter((entry) => entry.connectionState === "CONNECTED").map((entry) => entry.id));
  const priority = (offer: Offer) => offer.adapter !== null && connected.has(offer.adapter) ? 1 : 0;
  // Keep the catalogue's ordering within each evidence group.
  return [...offers].sort((first, second) => priority(second) - priority(first));
}
export type Lookup<T> =
  | { status: "ok" | "stale"; data: T }
  | { status: "missing-key" | "offline" | "limited" | "unauthorized" | "unavailable" | "cancelled" };
type Options = { signal?: AbortSignal; storage?: TmdbStorage | null; fetchImpl?: typeof fetch; now?: () => number };
type CacheValue = { at: number; data: DiscoveryTitle[] | DiscoveryEpisode | Availability };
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
  return typeof raw === "string" ? raw.replace(/[\u0000-\u001F\u007F]/g, "").trim().slice(0, 220) : "";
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

export function mapAvailability(payload: unknown, region: string, source?: CatalogSource): Availability | null {
  if (!regionSet.has(region)) return null;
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
    const route = url.pathname.match(/^\/(movie|tv)\/(\d+)(?:-[A-Za-z0-9_-]+)?(?:\/season\/(\d+))?\/watch\/?$/);
    const exact = route && (source === undefined
      || (source.kind === "episode"
        ? route[1] === "tv" && Number(route[2]) === source.seriesId && (route[3] === undefined || Number(route[3]) === source.season)
        : route[1] === source.kind && Number(route[2]) === source.id && route[3] === undefined));
    if (exact && url.origin === "https://www.themoviedb.org" && !url.username && !url.password) {
      url.hash = "";
      url.search = "";
      url.searchParams.set("locale", region);
      listing = url.href;
    }
  } catch { /* the listing is never an actual playback destination */ }
  const scope = source?.kind === "tv" ? "series" : source?.kind === "episode" ? "season" : source?.kind ?? null;
  return { region, offers, listing, scope };
}

export function episodeNumber(raw: string, allowZero = false): number | null {
  if (!/^\d{1,4}$/.test(raw)) return null;
  const value = Number(raw);
  return value >= (allowZero ? 0 : 1) ? value : null;
}

export function discoveryEpisode(
  title: Pick<DiscoveryTitle, "kind" | "id">, season: number, episode: number, options: Options = {},
): Promise<Lookup<DiscoveryEpisode>> {
  if (title.kind !== "tv" || idOf(title.id) == null
    || !Number.isInteger(season) || season < 0 || season > 9999
    || !Number.isInteger(episode) || episode < 1 || episode > 9999) return Promise.resolve({ status: "unavailable" });
  const path = `tv/${String(title.id)}/season/${String(season)}/episode/${String(episode)}`;
  return lookup(path, "episode:" + path, (payload) => {
    const response = record(payload);
    const id = idOf(response.id);
    const name = text(response.name);
    return id != null && name && response.season_number === season && response.episode_number === episode
      && (response.show_id === undefined || response.show_id === title.id)
      ? { kind: "episode", seriesId: title.id, id, title: name, season, episode } : null;
  }, options);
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
  title: CatalogSource, region: string, options: Options = {},
): Promise<Lookup<Availability>> {
  if (!regionSet.has(region) || idOf(title.id) == null
    || (title.kind === "episode" && (idOf(title.seriesId) == null || !Number.isInteger(title.season) || title.season < 0 || title.season > 9999)))
    return Promise.resolve({ status: "unavailable" });
  const path = title.kind === "episode"
    ? `tv/${String(title.seriesId)}/season/${String(title.season)}/watch/providers`
    : title.kind + "/" + String(title.id) + "/watch/providers";
  return lookup(path, region + ":" + path, (payload) => mapAvailability(payload, region, title), options);
}

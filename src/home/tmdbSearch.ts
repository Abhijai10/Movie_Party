/**
 * TMDB movie search for the shared watchlist (M9B).
 *
 * Design rules (inherited from the Home hero feed):
 *  - NEVER blocks the screen: every failure resolves to an empty suggestions
 *    list and manual entry still works.
 *  - The credential is the SAME per-device resolution as the hero: the key
 *    pasted in Settings → General, else the build-time default; no token at
 *    all means zero network and manual entry only.
 *  - A hard timeout + AbortController on every request.
 */

import { bundledTmdbToken, browserStorage, getTmdbToken, type TmdbStorage } from "./tmdbFeed";

export type TmdbSuggestion = {
  title: string;
  year: number | null;
  tmdbId: number;
  posterPath: string | null;
};

export type SuggestionFailureKind = "http" | "parse" | "network" | "no-token" | "empty-query";

const SEARCH_PATH = "https://api.themoviedb.org/3/search/movie?language=en-US&include_adult=false";
const POSTER_BASE = "https://image.tmdb.org/t/p/w342";
/** Hard per-request timeout — typing must never wait on a dead network. */
const FETCH_TIMEOUT_MS = 5000;

type SearchItem = {
  id?: unknown;
  title?: unknown;
  release_date?: unknown;
  poster_path?: unknown;
};

/** Map a TMDB search payload to suggestion shape. Testable, never throws. */
export function mapSearchPayload(payload: unknown): TmdbSuggestion[] | null {
  if (typeof payload !== "object" || payload === null) return null;
  const results = (payload as { results?: unknown }).results;
  if (!Array.isArray(results)) return null;

  const suggestions: TmdbSuggestion[] = [];
  for (const raw of results) {
    if (typeof raw !== "object" || raw === null) continue;
    const item = raw as SearchItem;
    const tmdbId = typeof item.id === "number" && Number.isFinite(item.id) ? item.id : null;
    const title = typeof item.title === "string" ? item.title.trim() : "";
    if (tmdbId == null || title.length === 0) continue;
    const release = typeof item.release_date === "string" ? item.release_date : null;
    const year =
      release != null && /^\d{4}/.test(release) ? Number.parseInt(release.slice(0, 4), 10) : null;
    const posterPath = typeof item.poster_path === "string" ? item.poster_path : null;
    suggestions.push({
      title,
      year: year != null && Number.isFinite(year) ? year : null,
      tmdbId,
      posterPath: posterPath ? `${POSTER_BASE}${posterPath}` : null,
    });
  }
  return suggestions;
}

/**
 * The credential actually used: the user's pasted key wins, else the build-time
 * shared default. Empty means "no credential" — callers skip the network.
 */
export function resolveSearchToken(storage: TmdbStorage | null): string {
  const pasted = storage == null ? "" : getTmdbToken(storage);
  if (pasted.length > 0) return pasted;
  return bundledTmdbToken();
}

export type SuggestionOutcome =
  | { kind: "ok"; suggestions: TmdbSuggestion[] }
  | { kind: SuggestionFailureKind };

/**
 * One search. Never throws: network failures, non-200 answers and unreadable
 * bodies all come back as a failure kind the UI can show as a plain sentence.
 */
export async function searchTmdbMovies(
  query: string,
  deps?: { storage?: TmdbStorage | null; fetchImpl?: typeof fetch },
): Promise<SuggestionOutcome> {
  const trimmed = query.trim();
  if (trimmed.length === 0) return { kind: "empty-query" };
  const storage = deps?.storage !== undefined ? deps.storage : browserStorage();
  const token = resolveSearchToken(storage);
  if (token.length === 0) return { kind: "no-token" };
  const fetchImpl = deps?.fetchImpl ?? (typeof fetch === "function" ? fetch : undefined);
  if (fetchImpl == null) return { kind: "network" };

  const controller = new AbortController();
  const timer = setTimeout(() => {
    controller.abort();
  }, FETCH_TIMEOUT_MS);
  try {
    const isBearer = token.startsWith("eyJ");
    const url = isBearer
      ? `${SEARCH_PATH}&query=${encodeURIComponent(trimmed)}`
      : `${SEARCH_PATH}&query=${encodeURIComponent(trimmed)}&api_key=${encodeURIComponent(token)}`;
    const headers: Record<string, string> = { accept: "application/json" };
    if (isBearer) headers.Authorization = `Bearer ${token}`;
    const response = await fetchImpl(url, { headers, signal: controller.signal });
    if (!response.ok) return { kind: "http" };
    let payload: unknown;
    try {
      payload = await response.json();
    } catch {
      return { kind: "parse" };
    }
    const mapped = mapSearchPayload(payload);
    return mapped != null && mapped.length > 0
      ? { kind: "ok", suggestions: mapped }
      : { kind: "ok", suggestions: [] };
  } catch {
    return { kind: "network" };
  } finally {
    clearTimeout(timer);
  }
}

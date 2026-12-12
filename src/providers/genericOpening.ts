import type { GenericSourceDescriptor } from "../backend/appRuntime";

/**
 * M18A: what the guest may do with the source the host published.
 *
 * The guest's browser is never driven on the strength of a descriptor arriving:
 * every branch below is something the guest presses.
 */

/**
 * The address the host was able to share, or `null` when it cannot be shared.
 *
 * A descriptor omits the address when the page's URL carries a query, a token,
 * a fragment, inline credentials, an opaque session slug or a private host, so
 * an empty answer here is the app's own decision rather than a missing feature.
 */
export function shareableAddress(
  source: GenericSourceDescriptor | null,
): string | null {
  const address = source?.destination.shareable;
  return typeof address === "string" && address.length > 0 ? address : null;
}

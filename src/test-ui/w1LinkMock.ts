/** TEST-ONLY. These literal synthetic input/output rows come from the exact
 * Rust decision fixture, not a second JavaScript URL classifier. Unknown mock
 * inputs fail closed. No URL is fetched or opened. */
import rows from "./w1-link-decisions.json";
import type { LinkDecision, LinkIntent } from "../providers/pasteLink";

export const linkRows = rows as { intent: LinkIntent; url: string; decision: LinkDecision }[];
export function mockLinkResolution(payload: unknown) {
  const { intent, url } = payload as { intent?: string; url?: string };
  return linkRows.find(row => row.intent === intent && row.url === url)?.decision ?? null;
}

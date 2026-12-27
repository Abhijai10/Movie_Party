import { invoke } from "@tauri-apps/api/core";
import { useEffect, useMemo, useState } from "react";

export type LinkIntent = "hostPaste" | "directResume" | "directRoom" | "manualRoom" | "officialYoutube" | "officialExternal";
export type LinkAction = "checkDirect" | "prepareYoutube" | "createManual" | "openExternal";
export type RoomLinkScope = { sessionGeneration: number; mediaId: string | null };
export type LinkDecision = {
  route: "empty" | "direct" | "youtube" | "website" | "unknown" | "unsupported";
  reason: string;
  platform: string;
  platformSupport: "nativeCandidate" | "officialPlayerCandidate" | "externalOnly" | "unavailable";
  verification: "notChecked" | "directCheckRequired" | "officialPlayerRequired" | "manualOnly" | "unavailable";
  hint: string;
  actions: LinkAction[];
  title: null;
  edition: "notObserved" | "sameVerifiedSourceRequired" | "independentAccessRequired";
  observedControls: string[];
  exactFileCheck?: boolean;
};
export const exactCost = "120s limit; 4 GiB at 10 Mbps ~57 min.";

/** Only the native decision can make a route available. A late response cannot
 * lend its action to new input, a different room/source or a new intent. */
export function useResolvedLink(raw: string, intent: LinkIntent, enabled: boolean, context?: string, scope?: RoomLinkScope, nativeContext = context) {
  const url = raw.trim();
  const generation = scope?.sessionGeneration, mediaId = scope?.mediaId;
  const key = JSON.stringify([url, intent, context, nativeContext, generation, mediaId]);
  const linkDecisionCycle = useMemo(() => [enabled, key] as const, [enabled, key]);
  const [resolved, setResolved] = useState<readonly [typeof linkDecisionCycle, LinkDecision | null]>();
  useEffect(() => {
    if (!linkDecisionCycle[0]) return;
    let retired = false;
    const publishLinkDecision = (value: LinkDecision | null) => {
      if (!retired) setResolved([linkDecisionCycle, Array.isArray(value?.actions) && typeof value.hint === "string" ? value : null]);
    };
    void invoke<LinkDecision | null>("resolve_link_capability", { url, intent, context: nativeContext ?? null, scope: generation === undefined ? null : { sessionGeneration: generation, mediaId } })
      .then(publishLinkDecision, () => { publishLinkDecision(null); });
    return () => { retired = true; };
  }, [linkDecisionCycle, url, intent, nativeContext, generation, mediaId]);
  const value = linkDecisionCycle[0] && resolved?.[0] === linkDecisionCycle ? resolved[1] : undefined;
  return { decision: value, hint: value?.hint ?? (value === null ? "Link check unavailable. Edit the link to retry." : "Checking link…") };
}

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
  const linkDecisionCycle = useMemo(() => ({ enabled, key }), [enabled, key]);
  const [resolved, setResolved] = useState<{ linkDecisionCycle: typeof linkDecisionCycle; value: LinkDecision | null }>();
  useEffect(() => {
    if (!linkDecisionCycle.enabled) return;
    let retired = false;
    void invoke<LinkDecision | null>("resolve_link_capability", { url, intent, context: nativeContext ?? null, scope: generation === undefined ? null : { sessionGeneration: generation, mediaId } })
      .then(value => { if (!retired) setResolved({ linkDecisionCycle, value: Array.isArray(value?.actions) && typeof value.hint === "string" ? value : null }); }, () => { if (!retired) setResolved({ linkDecisionCycle, value: null }); });
    return () => { retired = true; };
  }, [linkDecisionCycle, url, intent, nativeContext, generation, mediaId]);
  const value = linkDecisionCycle.enabled && resolved?.linkDecisionCycle === linkDecisionCycle ? resolved.value : undefined;
  return { decision: value, hint: value?.hint ?? (value === null ? "Link check unavailable. Edit the link to retry." : "Checking link…") };
}

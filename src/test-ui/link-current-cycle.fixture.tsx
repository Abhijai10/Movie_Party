// Owned test-only React lifecycle fixture. No actual Tauri IPC or provider
// navigation; a deliberately deferred local mock returns only synthetic facts.
import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { flushSync } from "react-dom";
import { mockIPC, mockWindows } from "@tauri-apps/api/mocks";
import { useResolvedLink, type LinkDecision, type LinkIntent, type RoomLinkScope } from "../providers/pasteLink";

type Props = { raw: string; intent: LinkIntent; enabled: boolean; context?: string; scope?: RoomLinkScope; nativeContext?: string };
type Call = { args: unknown; resolve: (value: unknown) => void; reject: (error: Error) => void; settled: boolean };
const calls: Call[] = [];
mockWindows("main");
mockIPC((command, args) => {
  if (command !== "resolve_link_capability") throw new Error("Unexpected synthetic IPC");
  return new Promise<unknown>((resolve, reject) => calls.push({ args, resolve, reject, settled: false }));
});

function View(p: Props) {
  const { decision, hint } = useResolvedLink(p.raw, p.intent, p.enabled, p.context, p.scope, p.nativeContext);
  const current = decision === undefined ? "pending" : decision === null ? "unavailable" : decision.reason;
  return <section id="result" data-state={current} data-action={decision?.actions.join(",") ?? ""}>{hint}</section>;
}
const mount = document.getElementById("root");
if (!mount) throw new Error("Missing fixture root");
const root = createRoot(mount);
function snapshot() {
  const node = document.getElementById("result");
  return node ? { state: node.dataset.state, action: node.dataset.action, hint: node.textContent } : null;
}
function settle(index: number, kind: string) {
  const call = calls[index];
  if (!call || call.settled) throw new Error("Missing or already settled synthetic call");
  call.settled = true;
  if (kind === "failure") { call.reject(new Error("Synthetic refusal")); return; }
  if (kind === "malformed") { call.resolve({ actions: "bad", hint: "Malformed" }); return; }
  const decision: LinkDecision = {
    route: "direct", reason: kind, platform: "synthetic", platformSupport: "nativeCandidate",
    verification: "directCheckRequired", hint: "Synthetic " + kind,
    actions: kind.startsWith("allow") ? ["checkDirect"] : [], title: null, edition: "notObserved", observedControls: [],
  };
  call.resolve(decision);
}
Object.assign(window, {
  linkCurrentCycleFixture: {
    render(p: Props, strict = false) {
      flushSync(() => { root.render(strict ? <StrictMode><View {...p} /></StrictMode> : <View {...p} />); });
      return snapshot();
    },
    snapshot,
    count() { return calls.length; },
    args(i: number) { return calls[i]?.args; },
    settle,
    unmount() { flushSync(() => { root.unmount(); }); return snapshot(); },
  },
});

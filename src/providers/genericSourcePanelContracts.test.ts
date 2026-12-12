import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";

/**
 * M18A: the guest's side of a shared website source.
 *
 * There is no DOM harness in this repository, so the panel's contract is pinned
 * by reading it: every command it can issue is one the guest pressed, and the
 * address the guest types never becomes something the app sends.
 */
const panel = readFileSync(
  new URL("./GenericSourcePanel.tsx", import.meta.url),
  "utf8",
);

function callsOf(name: string): string[] {
  return panel.match(new RegExp(`${name}\\([^)]*\\)`, "g")) ?? [];
}

describe("the guest's shared-source panel", () => {
  it("opens nothing until the guest presses a control", () => {
    expect(panel).not.toMatch(/useEffect/);
    expect(panel).not.toMatch(/onMount|autoOpen|autoplay/i);
    for (const call of [
      ...callsOf("approveGenericSource"),
      ...callsOf("openGenericSourceLocally"),
    ]) {
      expect(panel).toMatch(
        new RegExp(`onClick=\\{[^}]*${call.replace(/[.*+?^${}()|[\]\\]/g, "\\$&")}`),
      );
    }
  });

  it("always says which address the approval covers", () => {
    const approvals = callsOf("approveGenericSource").filter((call) =>
      call.includes("negotiation.generation"),
    );
    expect(approvals).toHaveLength(2);
    expect(approvals.some((call) => call.includes('"shared"'))).toBe(true);
    expect(approvals.some((call) => call.includes('"local"'))).toBe(true);
    for (const call of approvals) {
      expect(call).toMatch(/"shared"|"local"/);
    }
  });

  it("shows the shared address before the guest agrees to open it", () => {
    expect(panel).toMatch(/\{shareable\}/);
    expect(panel).toContain("Open the page the host shared");
  });

  it("explains an address that cannot be shared instead of inventing one", () => {
    expect(panel).toContain("cannot be shared safely");
    expect(panel).toContain("Address on this device");
    expect(panel).toContain("stays on this device");
  });

  it("takes the address from the guest's own input, never from a snapshot", () => {
    for (const call of callsOf("openGenericSourceLocally")) {
      expect(call).toContain("local.trim()");
    }
    expect(panel).not.toMatch(/shareable\s*\?\s*local/s);
  });
});

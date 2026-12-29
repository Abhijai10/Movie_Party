import { describe, expect, it } from "vitest";
import { readFileSync } from "node:fs";

const read = (path: string) => readFileSync(path, "utf8");
describe("B5 native manual floating companion boundary", () => {
  it("offers only the exact native manual-room action and closes stale leases", () => {
    const ui = read("src/components/mp/ManualFloatingPanelControls.tsx");
    const lobby = read("src/views/LobbyView.tsx");
    expect(lobby).toContain('!hideChat && manualScope && snapshot.room.roomId');
    expect(lobby).toContain("key={manualScope} generation={snapshot.sessionGeneration}");
    expect(ui).toContain('kind: "float", lease: current.lease, generation, roomId');
    expect(ui).toContain('!current.active || attempt.current !== current');
    expect(ui).toMatch(/if \(next === "floating" \|\| next === "restoreNeeded"\)[\s\S]*kind: "dock", lease: current\.lease/);
    expect(ui).toContain('current.lease !== payload.lease');
    expect(ui).not.toMatch(/window\.open|openOfficial|sendChatMessage|requestPlayCountdown|captureStream|navigator\.mediaDevices/);
  });
  it("native owner and permissions are independent of the renderer", () => {
    const native = read("src-tauri/src/manual_panel.rs");
    const lib = read("src-tauri/src/lib.rs");
    const snapshot = read("src-tauri/src/app_runtime.rs");
    expect(native).toContain('window.label() != "main"');
    expect(native).toContain('snapshot.provider.mode != "MANUAL_WEBSITE"');
    expect(native).toContain("snapshot.privacy_mode");
    expect(native).toContain("snapshot.ghost_mode");
    expect(native).toMatch(/owner\(&runtime\.snapshot\(\)\)/);
    expect(native).toContain("window.is_fullscreen().ok()?");
    expect(native).not.toMatch(/WebviewWindowBuilder|\.navigate\(|set_focus\(|set_position\(|open_external_url|capture::|process::Command/);
    expect(snapshot).toContain("queue_snapshot_retirement(&self.app_handle, snapshot)");
    for(const mode of ["privacy", "ghost"]) {
      expect(lib).toMatch(new RegExp(`set_${mode}_mode_for_session\\(enabled, session_generation\\)\\?;[\\s\\S]{0,100}retire_for_snapshot`));
    }
    const caps = JSON.parse(read("src-tauri/capabilities/default.json")) as { windows: string[]; permissions: string[] };
    expect(caps.windows).toEqual(["main"]);
    expect(caps.permissions).toEqual(["core:default", "core:window:allow-set-fullscreen"]);
  });
  it("uses the exact normal minimum and keeps the docked alternative", () => {
    const cfg = JSON.parse(read("src-tauri/tauri.conf.json")) as { app: { windows: [{ minWidth: number; minHeight: number }] } };
    const policy = read("src-tauri/src/manual_panel_policy.rs");
    expect(policy).toContain(`width: ${String(cfg.app.windows[0].minWidth)}.0`);
    expect(policy).toContain(`height: ${String(cfg.app.windows[0].minHeight)}.0`);
    expect(policy).toMatch(/set_floating\(false\);[\s\S]*set_minimum\(NORMAL_MINIMUM\);[\s\S]*resize\(lease.original\)/);
  });
});

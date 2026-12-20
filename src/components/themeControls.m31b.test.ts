import { createElement } from "react";
import { renderToStaticMarkup } from "react-dom/server";
import { describe, expect, it } from "vitest";
import { Button } from "./Button";
import { ThemeToggle, AppearanceChoice } from "./ThemeControl";
import { CinemaButton } from "./mp/CinemaButton";
import { MotionProvider } from "./mp/MotionProvider";
import { TailscaleSetupView } from "../views/TailscaleSetupView";

describe("M31B component semantics", () => {
  it("renders accessible theme switches without changing the shell", () => {
    const toggle = renderToStaticMarkup(createElement(ThemeToggle));
    expect(toggle).toContain('aria-label="Light appearance"');
    expect(toggle).toContain('aria-pressed="false"');
    const choices = renderToStaticMarkup(createElement(AppearanceChoice));
    expect(choices).toContain('role="group" aria-label="Appearance"');
    expect(choices.match(/aria-pressed="true"/g)).toHaveLength(1);
    expect(choices).toContain(">Dark<");
    expect(choices).toContain(">Light<");
  });

  it("renders regular and cinematic buttons with the same semantic size and disabled treatment", () => {
    const standard = renderToStaticMarkup(createElement(Button, {
      size: "settings", variant: "primary", isLoading: true, children: "Save settings",
    }));
    const cinematic = renderToStaticMarkup(createElement(MotionProvider, {
      children: createElement(CinemaButton, {
        size: "settings", variant: "primary", disabled: true, children: "Create a private cinema",
      }),
    }));
    for (const button of [standard, cinematic]) {
      expect(button).toContain("mp-button mp-button-primary mp-button--settings");
      expect(button).toContain('disabled=""');
    }
    expect(standard).toContain('aria-busy="true"');
  });

  it("retains explicit Tailscale recovery actions and separates detail from the error", () => {
    const props = {
      readiness: {
        state: "STOPPED" as const, code: null, ip: null, deviceName: null,
        message: "Technical detail for the connection check.",
      },
      openError: "Tailscale could not open. Try opening it manually.",
      isRefreshing: false,
      onRefresh() { return undefined; },
      onOpenSetup() { return undefined; },
    };
    const view = renderToStaticMarkup(createElement(MotionProvider, {
      children: createElement(TailscaleSetupView, props),
    }));
    expect(view.indexOf("Open Tailscale")).toBeLessThan(view.indexOf("<details"));
    expect(view.indexOf("Check again")).toBeLessThan(view.indexOf("<details"));
    expect(view).toContain('role="alert"');
    expect(view).toMatch(/<details[^>]*>[\s\S]*Technical detail for the connection check/);
    expect(view.match(/Technical detail for the connection check/g)).toHaveLength(1);
  });
});

import { readFileSync } from "node:fs";
import { runInNewContext } from "node:vm";
import { afterEach, describe, expect, it, vi } from "vitest";
import { currentTheme, setTheme, THEME_STORAGE_KEY } from "./theme";

const bootstrap = readFileSync(new URL("../../public/mp-theme.js", import.meta.url), "utf8");

afterEach(() => vi.unstubAllGlobals());

describe("Movie Party appearance", () => {
  it.each([["light", "light"], ["dark", "dark"], [null, "dark"], ["invalid", "dark"]])(
    "paints the boot document as %s without waiting for React",
    (saved, expected) => {
      const document = { documentElement: { dataset: {} } };
      const getItem = vi.fn(() => saved);
      runInNewContext(bootstrap, { document, window: { localStorage: { getItem } } });
      expect(getItem).toHaveBeenCalledWith(THEME_STORAGE_KEY);
      expect(document.documentElement.dataset).toEqual({ theme: expected });
    },
  );

  it("uses dark when boot storage is unavailable", () => {
    const document = { documentElement: { dataset: { theme: "dark" } } };
    const window = { get localStorage() { throw new Error("storage denied"); } };
    runInNewContext(bootstrap, { document, window });
    expect(document.documentElement.dataset.theme).toBe("dark");
  });

  it("updates the existing root and persists a local choice; storage failure does not undo it", () => {
    const root = { dataset: { theme: "dark" } };
    const setItem = vi.fn();
    vi.stubGlobal("document", { documentElement: root });
    vi.stubGlobal("window", { localStorage: { setItem } });
    setTheme("light");
    expect(currentTheme()).toBe("light");
    expect(setItem).toHaveBeenCalledWith(THEME_STORAGE_KEY, "light");
    setItem.mockImplementationOnce(() => { throw new Error("storage denied"); });
    setTheme("dark");
    expect(currentTheme()).toBe("dark");
    expect(root.dataset.theme).toBe("dark");
  });
});

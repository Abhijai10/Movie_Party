import {describe,it,expect} from "vitest";
import {win32,posix} from "node:path";
import {repositoryRelative,isDesktopSource} from "./production-inventory-paths.mjs";

describe("actual production inventory path semantics",()=>{
  it("handles native Windows paths and a checkout with spaces or src in its ancestry",()=>{
    const root="D:\\projects\\src\\Movie Party";
    const file=root+"\\src\\backend\\appRuntime.ts";
    const relative=repositoryRelative(win32,root,file);
    expect(relative).toBe("src/backend/appRuntime.ts");
    expect(isDesktopSource(relative)).toBe(true);
    expect(isDesktopSource(repositoryRelative(win32,root,root+"\\extension\\popup.js"))).toBe(false);
  });
  it("is identical for a POSIX checkout and never treats an ancestor as desktop src",()=>{
    const root="/Volumes/T7 Shield/src/project";
    expect(repositoryRelative(posix,root,root+"/src/backend/appRuntime.ts")).toBe("src/backend/appRuntime.ts");
    expect(isDesktopSource(repositoryRelative(posix,root,root+"/extension/popup.js"))).toBe(false);
    expect(isDesktopSource("src-tauri/src/mobile.rs")).toBe(false);
  });
});

import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import {execFileSync} from "node:child_process";
import { afterEach, describe, expect, it } from "vitest";
import { inspectWindows } from "./verify-windows-package.mjs";
import { expectedBuildQualification, inspectBuildQualification } from "./build-qualification.mjs";
import {checkReleaseSource} from "./check-release-source.mjs";

const source = "0123456789abcdef0123456789abcdef01234567";
const version = "0.9.13";
const roots = [];
function pe(dll = false) {
  const b = Buffer.alloc(512);
  b.write("MZ", 0);
  b.writeUInt32LE(128, 60);
  b.write("PE\0\0", 128, "binary");
  b.writeUInt16LE(0x8664, 132);
  b.writeUInt16LE(dll ? 0x2000 : 0, 150);
  b.writeUInt16LE(0x20b, 152);
  return b;
}
function fixture(extra = []) {
  const root = fs.mkdtempSync(path.join(os.tmpdir(), "mp-qualification-fixture-"));
  roots.push(root);
  const app = path.join(root, "movie-party.exe");
  const dll = path.join(root, "mpv-2.dll");
  const installer = path.join(root, "setup.exe");
  const notices = path.join(root, "notices.md");
  const phone = ["index.html", "app.js", "styles.css"].map((name) =>
    fs.readFileSync(new URL("../../src-tauri/mobile-web/" + name, import.meta.url)));
  fs.writeFileSync(app, Buffer.concat([
    pe(), Buffer.from("MP_BUILD_IDENTITY_V1|" + source + "|" + version + "|1.0|"),
    Buffer.from("movieparty"), ...phone, ...extra.map(x => Buffer.from(x)),
  ]));
  fs.writeFileSync(dll, pe(true));
  fs.writeFileSync(installer, "synthetic installer fixture; not a package acceptance");
  fs.writeFileSync(notices, "fixture FFmpeg notice");
  return {app, dll, installer, notices, source, version, signature:"unsigned-or-untrusted"};
}
afterEach(() => {
  for (const root of roots.splice(0)) fs.rmSync(root, {recursive:true, force:true});
});
describe("release qualification marker (synthetic binary/evidence only)", () => {
  it("refuses a correct source marker without the release qualification", async () => {
    await expect(inspectWindows(fixture())).rejects.toThrow(/qualification/i);
  });
  it("accepts only the exact qualified packed Windows source marker", async () => {
    const exact = expectedBuildQualification("windows-x64", source, version);
    const result = await inspectWindows(fixture([exact]));
    expect(result.embedded_qualification).toBe(exact);
  });
  it.each([
    ["developer", x => x.replace("|release|", "|developer|")],
    ["developer candidate", x => x.replace("|legacy-cli|", "|w2-developer-candidate|")],
    ["unattested worktree", x => x.replace("|tracked-clean-source|", "|unattested-source|")],
    ["wrong source", x => x.replace(source, "a".repeat(40))],
    ["wrong version", x => x.replace(version, "0.9.12")],
    ["wrong platform route", x => x.replace("|legacy-cli|", "|system-curl|")],
  ])("rejects %s even with the correct V1 identity", async (_name, mutate) => {
    const exact = expectedBuildQualification("windows-x64", source, version);
    await expect(inspectWindows(fixture([mutate(exact)]))).rejects.toThrow(/qualification/i);
  });
  it("rejects conflicting markers, permits only identical repeated linker strings", async () => {
    const exact = expectedBuildQualification("windows-x64", source, version);
    await expect(inspectWindows(fixture([exact, exact.replace("|release|", "|developer|")])))
      .rejects.toThrow(/qualification/i);
    await expect(inspectWindows(fixture([exact, exact]))).resolves.toMatchObject({
      embedded_qualification: exact,
    });
  });
  it("requires the Mac system transport and rejects an absent or foreign marker", () => {
    const exact = expectedBuildQualification("macos-aarch64", source, version);
    expect(inspectBuildQualification(Buffer.from(exact), "macos-aarch64", source, version)).toBe(exact);
    expect(() => inspectBuildQualification(Buffer.from("unqualified"), "macos-aarch64", source, version)).toThrow(/qualification/i);
    expect(() => inspectBuildQualification(Buffer.from(exact.replace("|system-curl|", "|legacy-cli|")), "macos-aarch64", source, version)).toThrow(/qualification/i);
  });
});


describe("fresh native staging source guard", () => {
  it("requires the exact clean revision and refuses tracked or nonignored untracked input after a build", () => {
    const root = fs.mkdtempSync(path.join(os.tmpdir(), "mp-release-source-fixture-"));
    roots.push(root);
    const git = (...args) => execFileSync("git", ["-C", root, ...args], {encoding:"utf8", stdio:["ignore","pipe","pipe"]});
    git("-c", "init.templateDir=", "init", "-q");
    fs.writeFileSync(path.join(root,".gitignore"),"target/\n");
    fs.writeFileSync(path.join(root,"source.txt"),"original");
    git("-c", "core.hooksPath=/dev/null", "add", ".");
    git("-c", "core.hooksPath=/dev/null", "-c", "commit.gpgsign=false", "-c", "user.name=Owned fixture", "-c", "user.email=fixture@example.invalid", "commit", "-qm", "owned fixture");
    const sha = git("rev-parse", "HEAD").trim();
    expect(checkReleaseSource(sha,root)).toBe(true);
    expect(() => checkReleaseSource("a".repeat(40),root)).toThrow(/mismatch/i);
    fs.mkdirSync(path.join(root,"target"));
    fs.writeFileSync(path.join(root,"target/build-result"),"ignored generated build");
    expect(checkReleaseSource(sha,root)).toBe(true);
    fs.writeFileSync(path.join(root,"source.txt"),"different");
    expect(() => checkReleaseSource(sha,root)).toThrow(/dirty/);
    fs.writeFileSync(path.join(root,"source.txt"),"original");
    expect(checkReleaseSource(sha,root)).toBe(true);
    fs.writeFileSync(path.join(root,"additional.js"),"new untracked packaging input");
    expect(() => checkReleaseSource(sha,root)).toThrow(/dirty/);
    fs.unlinkSync(path.join(root,"additional.js"));
    expect(checkReleaseSource(sha,root)).toBe(true);
  });
});

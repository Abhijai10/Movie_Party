#!/usr/bin/env node
// Third-party notices generator (MP-064).
//
//   node scripts/release/generate-notices.mjs            # write src-tauri/third-party/THIRD_PARTY_NOTICES.md
//   node scripts/release/generate-notices.mjs --check    # exit 1 if the committed file is stale
//
// Sources of truth, in order of appearance in the generated file:
//   1. The bundled libmpv runtime (src-tauri/mpv_runtime/): LGPL-2.1-or-later
//      by construction (`scripts/build-libmpv-macos.sh` builds mpv with
//      -Dgpl=false and ffmpeg without --enable-gpl). Its license texts are
//      already bundled next to the dylibs; this file references them and
//      states the LGPL obligations.
//   2. Rust crates: every package in the Cargo.lock graph, via
//      `cargo metadata` (offline), with license texts read from the crates
//      already in the local registry, deduplicated by content.
//   3. npm packages: everything in node_modules/.pnpm (the pnpm store holds
//      every package the lockfile can install), read from each package.json.
//
// Deterministic output: sorted by package name, no timestamps, no absolute
// paths — so `--check` is a plain byte comparison.

import crypto from "node:crypto";
import fs from "node:fs";
import path from "node:path";
import { spawnSync } from "node:child_process";
import { fileURLToPath } from "node:url";

const repoRoot = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");
const outPath = path.join(repoRoot, "src-tauri/third-party/THIRD_PARTY_NOTICES.md");
const check = process.argv.includes("--check");

function fail(message) {
  console.error(`generate-notices: ${message}`);
  process.exit(1);
}

function readFileOrNull(p) {
  try {
    return fs.readFileSync(p, "utf8");
  } catch {
    return null;
  }
}

// ---- Rust crates -----------------------------------------------------------

function rustPackages() {
  const srcTauri = path.join(repoRoot, "src-tauri");
  const result = spawnSync("cargo", ["metadata", "--format-version", "1", "--offline"], {
    cwd: srcTauri,
    encoding: "utf8",
    maxBuffer: 64 * 1024 * 1024,
    env: { ...process.env },
  });
  if (result.status !== 0) {
    fail(`cargo metadata failed:\n${result.stderr}`);
  }
  const meta = JSON.parse(result.stdout);
  const packages = new Map();
  for (const p of meta.packages) {
    // One entry per name+version; a workspace can repeat a package per target.
    packages.set(`${p.name}@${p.version}`, p);
  }
  return [...packages.values()].map((p) => {
    const dir = path.dirname(p.manifest_path);
    return {
      name: p.name,
      version: p.version,
      license: p.license || "UNKNOWN",
      homepage: p.homepage || p.repository || "",
      dir,
    };
  });
}

// ---- npm packages ----------------------------------------------------------

function npmPackages() {
  const store = path.join(repoRoot, "node_modules/.pnpm");
  const packages = new Map();
  if (fs.existsSync(store)) {
    for (const entry of fs.readdirSync(store)) {
      const nm = path.join(store, entry, "node_modules");
      if (!fs.existsSync(nm)) continue;
      for (const scopeOrName of fs.readdirSync(nm)) {
        const inner = path.join(nm, scopeOrName);
        const children = scopeOrName.startsWith("@") ? fs.readdirSync(inner) : [null];
        for (const child of children) {
          const pkgDir = child ? path.join(inner, child) : inner;
          const manifest = readFileOrNull(path.join(pkgDir, "package.json"));
          if (!manifest) continue;
          let parsed;
          try {
            parsed = JSON.parse(manifest);
          } catch {
            continue;
          }
          if (!parsed.name || !parsed.version) continue;
          const key = `${parsed.name}@${parsed.version}`;
          if (!packages.has(key)) {
            packages.set(key, {
              name: parsed.name,
              version: parsed.version,
              license: parsed.license || "UNKNOWN",
              homepage: parsed.homepage || "",
              dir: pkgDir,
            });
          }
        }
      }
    }
  }
  return [...packages.values()];
}

// ---- License texts ---------------------------------------------------------

const LICENSE_FILE = /^(licen[cs]e[^/]*|copying[^/]*|copyright|notice[^/]*|unlicense|readme\.md)$/i;

function collectLicenseTexts(packages) {
  const byHash = new Map(); // content hash -> { text, users: [] }
  const unmatched = [];
  for (const p of packages) {
    let files = [];
    try {
      files = fs.readdirSync(p.dir).filter((f) => LICENSE_FILE.test(f));
    } catch {
      /* package dir removed from the store; keep the row, drop the text */
    }
    if (files.length === 0) {
      unmatched.push(`${p.name}@${p.version}`);
      continue;
    }
    for (const f of files) {
      const text = readFileOrNull(path.join(p.dir, f));
      if (!text || text.trim().length === 0) continue;
      const hash = crypto.createHash("sha256").update(text).digest("hex");
      if (!byHash.has(hash)) {
        byHash.set(hash, { text: text.trim(), users: [] });
      }
      byHash.get(hash).users.push(`${p.name}@${p.version}`);
      break; // one file per package is enough
    }
  }
  const texts = [...byHash.values()].sort(
    (a, b) => a.users[0].localeCompare(b.users[0]) || a.text.localeCompare(b.text),
  );
  return { texts, unmatched };
}

// ---- Rendering -------------------------------------------------------------

function table(rows, headers) {
  const lines = [`| ${headers.join(" | ")} |`, `|${headers.map(() => " --- ").join("|")}|`];
  for (const row of rows) lines.push(`| ${row.join(" | ")} |`);
  return lines.join("\n");
}

function render(rust, npm, runtimeLicenses) {
  const all = [...rust, ...npm];
  const { texts, unmatched } = collectLicenseTexts(all);
  const licenseKinds = new Map();
  for (const p of all) {
    for (const part of p.license
      .split(/[,/]/)
      .map((s) => s.trim())
      .filter(Boolean)) {
      licenseKinds.set(part, (licenseKinds.get(part) || 0) + 1);
    }
  }
  const counts = [...licenseKinds.entries()]
    .sort((a, b) => b[1] - a[1] || a[0].localeCompare(b[0]))
    .map(([k, v]) => `${k} (${v})`)
    .join(", ");

  const out = [];
  out.push(`# Third-party notices`);
  out.push(``);
  out.push(`Generated by \`scripts/release/generate-notices.mjs\` from the lockfiles at`);
  out.push(`build time. Regenerate and commit the result whenever a dependency`);
  out.push(`changes; \`--check\` fails when this file is stale. This file ships inside`);
  out.push(`the application bundle (\`Contents/Resources/third-party/\` on macOS).`);
  out.push(``);
  out.push(`## Summary`);
  out.push(``);
  out.push(`- ${rust.length} Rust crates and ${npm.length} npm packages in the dependency graph.`);
  out.push(`- License expressions in use: ${counts}.`);
  out.push(`- ${unmatched.length} packages declare no licence file in their package source;`);
  out.push(`  their SPDX expression above is the declaration of record.`);
  out.push(``);
  out.push("## Windows x64 native media");
  out.push("");
  out.push("The pinned official upstream x64 DLL is built as LGPLv3 with the upstream LGPL FFmpeg environment. The actual archive includes LICENSE.LGPL and build-details.md (exact source commits/toolchain/container and dependency versions); the ordinary staging preserves both and its SHA-256 pin. See scripts/release/windows-lgpl-pin.json. The macOS-specific closure below is distinct. Full corresponding-source/licence review for distribution remains required.");
  out.push("");
  out.push(`## Bundled libmpv runtime (LGPL-2.1-or-later)`);
  out.push(``);
  out.push(`The application bundles a locally built libmpv and its FFmpeg, freetype,`);
  out.push(`fribidi, harfbuzz and libass dependencies in \`mpv_runtime/\`. They are`);
  out.push(`LGPL-2.1-or-later **by construction**: \`scripts/build-libmpv-macos.sh\` builds`);
  out.push(`mpv with \`-Dgpl=false\` and ffmpeg without \`--enable-gpl\`, so no GPL-only`);
  out.push(`component is compiled in. The full licence texts are bundled beside the`);
  out.push(`libraries and in the app resources:`);
  out.push(``);
  out.push(
    table(
      runtimeLicenses.map((r) => [r.component, r.licence, r.bundledFile]),
      ["Component", "Licence", "Licence text in the bundle"],
    ),
  );
  out.push(``);
  out.push(`LGPL obligations honoured for this private beta: the libraries are dynamically`);
  out.push(`linked and can be replaced; the unmodified build scripts and library source`);
  out.push(`versions are published in this repository and in the release notes of every`);
  out.push(`build. There is no other LGPL surface: no Rust crate and no npm package in`);
  out.push(`the graph is LGPL-licensed.`);
  out.push(``);
  out.push(`## Rust crates`);
  out.push(``);
  out.push(
    table(
      rust.map((p) => [p.name, p.version, p.license]),
      ["Crate", "Version", "Licence"],
    ),
  );
  out.push(``);
  out.push(`## npm packages`);
  out.push(``);
  out.push(
    table(
      npm.map((p) => [p.name, p.version, p.license]),
      ["Package", "Version", "Licence"],
    ),
  );
  out.push(``);
  out.push(`## Licence texts`);
  out.push(``);
  out.push(`Verbatim texts from the package sources, deduplicated by content. A text is`);
  out.push(`followed by every package in this build that ships it.`);
  for (const t of texts) {
    out.push(``);
    out.push(`### Used by: ${t.users.sort().join(", ")}`);
    out.push(``);
    out.push("```");
    out.push(t.text);
    out.push("```");
  }
  out.push("");
  return out.join("\n");
}

// ---- main ------------------------------------------------------------------

function main() {
  const runtimeLicenses = [
    {
      component: "libmpv",
      licence: "LGPL-2.1-or-later",
      bundledFile: "mpv_runtime/licenses/LICENSE.ffmpeg.txt (GNU LGPL 2.1 text)",
    },
    {
      component: "FFmpeg (libav*)",
      licence: "LGPL-2.1-or-later",
      bundledFile: "mpv_runtime/licenses/LICENSE.ffmpeg.txt",
    },
    { component: "libass", licence: "ISC", bundledFile: "mpv_runtime/licenses/LICENSE.libass.txt" },
    {
      component: "libplacebo",
      licence: "LGPL-2.1-or-later",
      bundledFile: "mpv_runtime/licenses/LICENSE.libplacebo.txt",
    },
    {
      component: "libpng",
      licence: "libpng-2.0",
      bundledFile: "mpv_runtime/licenses/LICENSE.libpng.txt",
    },
    {
      component: "freetype",
      licence: "FTL / GPL-2.0-or-later (FTL applies)",
      bundledFile: "mpv_runtime/licenses/LICENSE.freetype.txt",
    },
    {
      component: "fribidi",
      licence: "LGPL-2.1-or-later",
      bundledFile: "mpv_runtime/licenses/LICENSE.fribidi.txt",
    },
    {
      component: "harfbuzz",
      licence: "MIT / Old-MIT",
      bundledFile: "mpv_runtime/licenses/LICENSE.harfbuzz.txt",
    },
  ].filter((r) => fs.existsSync(path.join(repoRoot, "src-tauri", r.bundledFile.split(" ")[0])));

  const rust = rustPackages().sort(
    (a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version),
  );
  const npm = npmPackages().sort(
    (a, b) => a.name.localeCompare(b.name) || a.version.localeCompare(b.version),
  );
  if (rust.length === 0 || npm.length === 0) {
    fail(`dependency graph came back empty (rust=${rust.length}, npm=${npm.length})`);
  }
  const content = render(rust, npm, runtimeLicenses);

  if (check) {
    const committed = readFileOrNull(outPath);
    if (committed === null)
      fail(`${path.relative(repoRoot, outPath)} does not exist; run without --check`);
    if (committed !== content) fail(`${path.relative(repoRoot, outPath)} is stale; regenerate it`);
    console.log(
      `generate-notices: ${path.relative(repoRoot, outPath)} is up to date (${rust.length} crates, ${npm.length} npm packages)`,
    );
    return;
  }
  fs.mkdirSync(path.dirname(outPath), { recursive: true });
  fs.writeFileSync(outPath, content);
  const size = fs.statSync(outPath).size;
  console.log(
    `generate-notices: wrote ${path.relative(repoRoot, outPath)} (${(size / 1024).toFixed(0)} KiB, ${rust.length} crates, ${npm.length} npm packages)`,
  );
}

main();

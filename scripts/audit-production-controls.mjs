// Reproducible source inventory, not a claim of physical acceptance.
// Run from any directory: node scripts/audit-production-controls.mjs [--check]
import { existsSync, readFileSync, readdirSync, writeFileSync } from "node:fs";
import pathImplementation, { dirname, join, normalize, resolve } from "node:path";
import { repositoryRelative, isDesktopSource } from "./production-inventory-paths.mjs";
import { fileURLToPath } from "node:url";
import ts from "typescript";

const root = fileURLToPath(new URL("../", import.meta.url));
const absolute = (path) => resolve(root, path);
const rel = (path) => repositoryRelative(pathImplementation, root, path);
const read = (path) => readFileSync(path, "utf8");
const single = (value) => String(value ?? "").replace(/\s+/g, " ").trim();
const plain = (value) => single(value).slice(0, 260);
const sourceRefs = new Map();
const registered = new Map();
const rows = [];

const walker = (dir) => readdirSync(dir, { withFileTypes: true })
  .sort((a, b) => a.name.localeCompare(b.name, "en"))
  .flatMap((item) => item.isDirectory() ? walker(join(dir, item.name)) : [join(dir, item.name)]);

const rustMain = absolute("src-tauri/src/lib.rs");
const handlers = read(rustMain).match(/\.invoke_handler\(verified_profile_commands\(tauri::generate_handler!\[([\s\S]*?)\]\)\)/)?.[1];
if (!handlers) throw new Error("Missing Tauri registration list.");
for (const input of handlers.split(",").map((part) => part.trim()).filter(Boolean)) {
  const name = input.split("::").at(-1);
  if (registered.has(name)) throw new Error("Duplicate registered command: " + name);
  registered.set(name, { registration: input, function: "" });
}
for (const path of walker(absolute("src-tauri/src")).filter((item) => item.endsWith(".rs"))) {
  const content = read(path);
  for (const match of content.matchAll(/#\[tauri::command(?:\([^\n]+\))?\]\s*(?:#\[[^\n]+\]\s*)*(?:pub(?:\([^)]+\))?\s+)?(?:async\s+)?fn\s+(\w+)/g)) {
    const entry = registered.get(match[1]);
    if (!entry) continue;
    const location = rel(path) + ":" + String(content.slice(0, match.index).split("\n").length);
    if (entry.function) throw new Error("Ambiguous command definition: " + match[1]);
    entry.function = location;
  }
}
for (const [name, entry] of registered) {
  if (!entry.function) throw new Error("Registered desktop command has no definition: " + name);
}

const blank = (kind, location, label, operation, condition = "", note = "") => {
  rows.push([kind, location, label, operation, condition, note, "PHYSICAL NOT RUN"]);
};

const roots = ["src/main.tsx", "src/youtube/bridge.js", "extension/background.js", "extension/popup.js", "src-tauri/mobile-web/app.js"];
const graph = new Map();
const callers = new Map();
const seen = new Set();
const bareCommands = new Set();
const commandNames = (node) => {
  if (!node) return [];
  if (ts.isStringLiteralLike(node)) return [node.text];
  if (ts.isParenthesizedExpression(node)) return commandNames(node.expression);
  // A production wrapper can choose which registered command to invoke.
  if (ts.isConditionalExpression(node)) return [...commandNames(node.whenTrue), ...commandNames(node.whenFalse)];
  return [];
};
const controlled = new Set(["a", "button", "summary", "form", "input", "textarea", "select", "details", "audio", "video"]);
const eventName = (name) => /^on(Click|Change|Submit|Key|Blur|Double|Input|Pointer|Mouse|Touch|Focus|Open|Close|Toggle|Select|Request|Save|Confirm|Dismiss|Retry|Back|Remove|Play|Pause|Ready|Join|Snapshot|Seek|Mode|Error|Cancel|Vote|Share|Schedule|Leave|Start|Send|Replace|Reveal|Preferences|Action|Continue|End|Approve|Confirm|Details|Section|Create|Copy|Supplied|Theme|History|Answered|Setting|Accept|Decline|Refresh|Unlock)/.test(name);
const scan = (path) => {
  path = normalize(path);
  if (seen.has(path)) return;
  seen.add(path);
  const content = read(path);
  const source = ts.createSourceFile(rel(path), content, ts.ScriptTarget.Latest, true,
    path.endsWith(".tsx") ? ts.ScriptKind.TSX : path.endsWith(".js") ? ts.ScriptKind.JS : ts.ScriptKind.TS);
  graph.set(path, source);
  const location = (node) => rel(path) + ":" + String(source.getLineAndCharacterOfPosition(node.getStart(source)).line + 1);
  const follow = (include) => {
    if (!include.startsWith(".")) return;
    const found = resolve(dirname(path), include);
    const candidates = [found, ...[".ts", ".tsx", ".js", ".mjs"].map((ext) => found + ext),
      ...["index.ts", "index.tsx", "index.js"].map((index) => join(found, index))];
    const next = candidates.find((candidate) => /\.(ts|tsx|js|mjs)$/.test(candidate) && existsSync(candidate));
    if (next) scan(next);
  };
  const ownerName = (node) => {
    for (let parent = node.parent; parent && parent !== source; parent = parent.parent) {
      if ((ts.isVariableDeclaration(parent) || ts.isFunctionDeclaration(parent) || ts.isMethodDeclaration(parent)) && parent.name)
        return parent.name.getText(source);
    }
    return "(module)";
  };
  const visit = (node) => {
    if (
      (ts.isImportDeclaration(node) || ts.isExportDeclaration(node)) &&
      node.moduleSpecifier && ts.isStringLiteralLike(node.moduleSpecifier) &&
      !(ts.isImportDeclaration(node) && node.importClause?.isTypeOnly)
    ) follow(node.moduleSpecifier.text);

    if (ts.isIdentifier(node) &&
        !(ts.isImportSpecifier(node.parent) || ts.isImportClause(node.parent) ||
          ((ts.isVariableDeclaration(node.parent) || ts.isFunctionDeclaration(node.parent)) && node.parent.name === node))) {
      const locations = callers.get(node.text) ?? new Set();
      locations.add(location(node));
      callers.set(node.text, locations);
    }

    if (ts.isCallExpression(node)) {
      const method = node.expression.getText(source);
      const first = node.arguments[0];
      if (isDesktopSource(rel(path)) && /^(invoke|invokeSnapshot|invokeChecked|invokeRawFallback)$/.test(method)) {
        for (const name of commandNames(first)) {
          const spot = location(node);
          const wrapper = ownerName(node);
          const matches = sourceRefs.get(name) ?? [];
          matches.push({ spot, wrapper });
          sourceRefs.set(name, matches);
          if (!name.includes("|") && !registered.has(name)) bareCommands.add(name);
        }
      }
      if (first && ts.isStringLiteralLike(first)) {
        if (node.expression.kind === ts.SyntaxKind.ImportKeyword) follow(first.text);
        if (/\.addEventListener$/.test(method) && /^(keydown|keyup|click|submit|change|pointerdown)$/.test(first.text)) {
          blank("DOM_LISTENER", location(node), first.text, method + " → " + plain(node.arguments[1]?.getText(source)),
            "(listener lifecycle)", "Trace keyboard focus, guest/host gating and return/ack separately.");
        }
        if (method === "ask" && rel(path) === "extension/popup.js")
          blank("EXTENSION_MESSAGE", location(node), first.text, plain(node.getText(source)), "(POPUP → worker)", "Resolve in background.js; browser consent applies.");
      }
    }
    if (ts.isJsxOpeningElement(node) || ts.isJsxSelfClosingElement(node)) {
      const tag = node.tagName.getText(source);
      const attrs = node.attributes.properties.filter(ts.isJsxAttribute);
      const reader = (label) => attrs.find((attr) => attr.name.getText(source) === label)?.initializer?.getText(source);
      const handlers = attrs.filter((attr) => eventName(attr.name.getText(source)));
      if (controlled.has(tag) || handlers.length) {
        const op = handlers.map((attr) => attr.name.getText(source) + "=" + plain(attr.initializer?.getText(source))).join(" ");
        const direct = reader("href") ?? reader("formAction") ?? reader("type") ?? "";
        const childText = ts.isJsxElement(node.parent)
          ? node.parent.children.filter(ts.isJsxText).map((part) => single(part.getText(source))).join(" ").trim() : "";
        const note = reader("data-testid") ?? reader("id") ?? "";
        const label = reader("aria-label") ?? reader("title") ?? (childText || note || "<" + tag + ">");
        const test = note ? " Selector: " + note + "." : "";
        const guard = reader("disabled") ?? reader("aria-disabled") ?? reader("inert") ?? "";
        blank("DESKTOP_JSX", location(node), plain(label), plain(op || direct || "native " + tag),
          plain(guard), "Static candidate; dynamic JSX may share controls." + test);
      }
    }
    ts.forEachChild(node, visit);
  };
  visit(source);
};
for (const entry of roots) scan(absolute(entry));

for (const entry of ["extension/popup.html", "src-tauri/mobile-web/index.html"]) {
  const content = read(absolute(entry));
  for (const match of content.matchAll(/<(button|input|form|a|select|textarea|summary)\b([^>]*?)>/g)) {
    const line = content.slice(0, match.index).split("\n").length;
    const id = match[2].match(/\bid="([^"]+)"/)?.[1] ?? "(generated or implicit)";
    const label = match[2].match(/\baria-label="([^"]+)"/)?.[1] ?? id;
    blank(entry.startsWith("extension") ? "EXTENSION_HTML" : "PHONE_HTML", entry + ":" + line,
      label, "#" + id, plain(match[2]), "Check its registered JS listener and authorization; physical acceptance separate.");
  }
}

for (const [name, entry] of registered) {
  const sources = sourceRefs.get(name) ?? [];
  const declared = sources.map(({ wrapper, spot }) => wrapper + "@" + spot).join(" / ");
  const refCount = sources.reduce((sum, { wrapper }) => sum + (
    wrapper === "(module)" ? 1 : (callers.get(wrapper)?.size ?? 0)), 0);
  blank("REGISTERED_IPC", entry.function, name, entry.registration,
    declared, sources.length ? "Static wrapper occurrences: " + refCount + " (may include local indirect retention)" :
      "No static frontend string in the reachable module graph. Do not delete without platform/compatibility review.");
}
for (const [name, refs] of sourceRefs) {
  if (!registered.has(name)) for (const { spot, wrapper } of refs) {
    blank("OTHER_IPC", spot, name, wrapper, "", "Platform plugin or unregistered command; inspect.");
  }
}
if (bareCommands.size) throw new Error("Unregistered production desktop invocation: " + [...bareCommands].sort().join(", "));
for (const [tag, location, label, operation] of [
  ["DESKTOP_ENTRY", "src/main.tsx", "Movie Party desktop", "Only mounts AppShell if native runtime is present"],
  ["APP_ROUTE", "src/components/appRouting.ts", "Setup, onboarding, Home, Create, Join, Lobby, Ready, Cinema, Friends, Watchlist, Discover, Schedule, Settings and confirmations", "resolveAppScreen"],
  ["OS_CALLBACK", "src-tauri/src/lib.rs", "Cold-start, live and command-line invite URL", "queue_opened_invite → list_pending_deep_links / acknowledge"],
  ["INVITE_ROUTE", "src/invites/linkRouting.ts", "Verified room invitation and friend invitation", "routeInviteTarget / describeNativeInvite"],
  ["PHONE_HTTP", "src-tauri/src/app_runtime/mobile.rs", "Pair / state / playback / chat / reaction / watchlist / schedule / unpair", "Actual allowlist and private endpoint, not desktop camera/call"],
  ["EXTENSION_ENTRY", "extension/manifest.json", "Browser companion popup / native messaging worker", "Production manifest and operating-system native host"],
]) blank(tag, location, label, operation, "(platform + session)", "See hand-traced matrix for requirements, authority and evidence.");

rows.sort((a, b) => [a[0], a[1], a[2]].join().localeCompare([b[0], b[1], b[2]].join(), "en"));
const output = rows.map((row) => row.map(single).join("\t")).join("\n");
const title = "kind\tproduction source\tlabel / command\tcallback / registration\tdisabled / caller candidates\tverification note\tphysical acceptance\n";
const ledger = absolute("docs/tracking/PRODUCTION_CONTROL_SOURCE_INDEX.tsv");
if (process.argv.includes("--check")) {
  if (!existsSync(ledger) || read(ledger) !== title + output + "\n")
    throw new Error("Production control source index is stale; regenerate and review.");
} else {
  writeFileSync(ledger, title + output + "\n");
}
console.log("Production inventory:", rows.length, "rows,", graph.size, "reachable code modules,", registered.size, "registered commands, 0 missing bare IPC.");
for (const kind of [...new Set(rows.map(([item]) => item))].sort())
  console.log(kind, rows.filter(([item]) => item === kind).length);

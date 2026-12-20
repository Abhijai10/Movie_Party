import { copyFile, lstat, mkdir, readFile, realpath, writeFile } from "node:fs/promises";
import { createHash } from "node:crypto";
import { join, resolve, basename, dirname, sep } from "node:path";
import { fileURLToPath } from "node:url";

const root = await realpath(fileURLToPath(new URL("..", import.meta.url)));
const target = join(root, "target");
const destination = resolve(root, process.argv[2] || "target/phone-remote-web");
if (!destination.startsWith(target + sep)) throw new Error("Choose a new folder under target/.");
await mkdir(target, { recursive: true });
if ((await lstat(target)).isSymbolicLink() || await realpath(dirname(destination)) !== dirname(destination)) {
  throw new Error("Choose a direct, local path under target/, not through a symlink.");
}
await mkdir(destination);
const sources = ["index.html", "styles.css", "app.js"].map((name) => join(root, "src-tauri", "mobile-web", name));
sources.push(join(root, "docs", "PHONE_REMOTE.md"));
const checksums = [];
for (const source of sources) {
  const name = basename(source);
  const output = join(destination, name);
  await copyFile(source, output);
  checksums.push(createHash("sha256").update(await readFile(output)).digest("hex") + "  " + name);
}
await writeFile(join(destination, "SHA256SUMS"), checksums.join("\n") + "\n", { flag: "wx" });
console.log(destination);

import { fileURLToPath } from "node:url";
import nodeSuites from "./scripts/verification/node-suites.json";
import { defineConfig } from "vitest/config";
import react from "@vitejs/plugin-react";
import { preserveReleaseArtifacts } from "./src/release/preserveReleaseArtifacts";

const host = process.env.TAURI_DEV_HOST;

export default defineConfig({
  // Keep the legacy dist/rc preservation guard active until the one-time M29B
  // migration to release-artifacts/ has completed on this checkout; after that
  // the plugin can be removed. New candidates are written outside dist/.
  plugins: [
    react(),
    preserveReleaseArtifacts({ root: fileURLToPath(new URL(".", import.meta.url)) }),
  ],
  clearScreen: false,
  server: {
    host: host ?? false,
    port: 1420,
    strictPort: true,
    hmr: host
      ? {
          protocol: "ws",
          host,
          port: 1421,
        }
      : undefined,
    watch: {
      ignored: ["**/src-tauri/**"],
    },
  },
  envPrefix: ["VITE_", "TAURI_ENV_*"],
  build: {
    target: process.env.TAURI_ENV_PLATFORM === "windows" ? "chrome105" : "safari13",
    // Keep the established Safari 13 / Chrome 105 targets and aggregate
    // CI byte budget. Standard compression only, no property mangling.
    // One worker limits build-time memory on the owner's 8 GB Mac.
    minify: process.env.TAURI_ENV_DEBUG ? false : "terser",
    terserOptions: { maxWorkers: 1, compress: { passes: 3 } },
    sourcemap: Boolean(process.env.TAURI_ENV_DEBUG),
  },
  test: {
    // Each listed native Node test suite is executed by node-suites.test.ts.
    exclude: [...nodeSuites, "**/node_modules/**", "**/dist/**", "**/._*", "**/target/**", "**/src-tauri/**"],
  },
});

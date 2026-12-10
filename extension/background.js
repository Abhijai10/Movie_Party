// Movie Party companion — service worker (Chrome and Edge).
//
// All behaviour lives in `core/`, shared with the Safari package. This file is
// only the wiring: it picks the extension namespace the current browser
// provides and hands it to the core. `chrome` exists on every MV3 browser
// targeted here; `browser` is preferred where a polyfill or Safari injected it,
// so the same callback-based calls keep working.

import { createCompanion, detectBrowser } from "./core/companion.js";

const api = globalThis.browser ?? globalThis.chrome;

createCompanion(api, { browser: detectBrowser() }).start();

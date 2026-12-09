import { StrictMode } from "react";
import { createRoot } from "react-dom/client";
import { App } from "./app/App";
import { ErrorBoundary } from "./components/ErrorBoundary";
import "./styles.css";

const rootElement = document.getElementById("root");

if (!rootElement) {
  throw new Error("Movie Party root element was not found.");
}

// The shell talks to the Rust half through the Tauri IPC bridge. Served as a
// plain web page there is no bridge, so mounting it would throw on the first
// snapshot, event or deep-link call. Say what is missing instead.
const hasDesktopRuntime = "__TAURI_INTERNALS__" in window;

createRoot(rootElement).render(
  <StrictMode>
    <ErrorBoundary>
      {hasDesktopRuntime ? (
        <App />
      ) : (
        <div className="runtime-required" role="status">
          <h1>Movie Party</h1>
          <p>
            This preview is the web build. Open the Movie Party desktop app on this computer to
            reach your cinema.
          </p>
        </div>
      )}
    </ErrorBoundary>
  </StrictMode>,
);

// The boot splash (index.html) painted instantly while the bundle loaded;
// this file running means React is mounted. Fade the splash away and let
// the app's own loading state take over. The safety timeout guarantees the
// splash can never stick around even if the fade transition never fires.
const bootSplash = document.getElementById("boot-splash");
if (bootSplash) {
  window.setTimeout(() => {
    bootSplash.style.transition = "opacity 220ms ease-out";
    bootSplash.style.opacity = "0";
    bootSplash.addEventListener(
      "transitionend",
      () => {
        bootSplash.remove();
      },
      { once: true },
    );
  }, 60);
  window.setTimeout(() => {
    bootSplash.remove();
  }, 4000);
}

import { StrictMode } from "react";
import { flushSync } from "react-dom";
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

// The boot splash (index.html) painted instantly while the bundle loaded.
// Commit the first frame synchronously and drop the splash in the same turn:
// fading it instead left the app's own content sitting under a fixed overlay
// for a quarter of a second, and for four seconds whenever the transition
// never fired.
const root = createRoot(rootElement);

flushSync(() => {
  root.render(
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
});

document.getElementById("boot-splash")?.remove();

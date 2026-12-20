// Same-origin, blocking bootstrap: the saved palette owns the first splash frame.
(() => {
  let theme = "dark";
  let performance = "balanced";
  try {
    if (window.localStorage.getItem("movie-party.theme") === "light") theme = "light";
    const saved = window.localStorage.getItem("movie-party.performance");
    if (saved === "cinematic" || saved === "low") performance = saved;
  } catch {
    // A restricted webview can still start in the default theme.
  }
  document.documentElement.dataset.theme = theme;
  document.documentElement.dataset.performance = performance;
})();

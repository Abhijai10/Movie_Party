// Same-origin, blocking bootstrap: the saved palette owns the first splash frame.
(() => {
  let theme = "dark";
  try {
    if (window.localStorage.getItem("movie-party.theme") === "light") theme = "light";
  } catch {
    // A restricted webview can still start in the default theme.
  }
  document.documentElement.dataset.theme = theme;
})();

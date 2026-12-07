// Applies the saved theme before the page paints. A classic script, so it
// runs before the stylesheets are used.
(function () {
  try {
    var theme = localStorage.getItem("psh.theme");
    if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
    var density = localStorage.getItem("psh.density");
    if (density === "compact") document.documentElement.dataset.density = density;
    // A tab with a saved session resumes it (app.js): keep the sign-in
    // form out of sight meanwhile, so it does not flash before the files.
    if (sessionStorage.getItem("psh.session") && location.pathname !== "/signup") {
      document.documentElement.dataset.resuming = "";
    }
  } catch (error) {
    // Storage is unavailable; follow the system.
  }
})();

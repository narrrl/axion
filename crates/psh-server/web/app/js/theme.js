// Applies the saved theme before the page paints. A classic script, so it
// runs before the stylesheets are used.
(function () {
  try {
    var theme = localStorage.getItem("psh.theme");
    if (theme === "light" || theme === "dark") document.documentElement.dataset.theme = theme;
    var density = localStorage.getItem("psh.density");
    if (density === "compact") document.documentElement.dataset.density = density;
  } catch (error) {
    // Storage is unavailable; follow the system.
  }
})();

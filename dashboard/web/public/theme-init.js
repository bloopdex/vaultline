// Applies the saved theme before the first paint (an external file: the CSP forbids inline scripts).
(function () {
  try {
    var t = localStorage.getItem("vaultline-theme");
    var dark = t === "dark" || ((t === null || t === "system") && matchMedia("(prefers-color-scheme: dark)").matches);
    document.documentElement.classList.toggle("dark", dark);
  } catch (e) {
    /* storage unavailable: system default */
  }
})();

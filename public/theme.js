// Se ejecuta antes de pintar para que la app no parpadee con el otro tema.
// Los cambios posteriores los aplica src/lib/theme.ts, con la misma clave.
(() => {
  const saved = localStorage.getItem("nova-theme");
  const dark = saved ? saved === "dark" : matchMedia("(prefers-color-scheme: dark)").matches;
  document.documentElement.dataset.theme = dark ? "dark" : "light";
})();

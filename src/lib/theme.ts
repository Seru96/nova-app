import { api } from "./api";

export type Theme = "system" | "light" | "dark";

/** La misma clave que lee `public/theme.js` al arrancar. */
const KEY = "nova-theme";
const systemDark = window.matchMedia("(prefers-color-scheme: dark)");

/** Preferencia de este dispositivo; no se comparte con el Nodo Cerebro. */
export function savedTheme(): Theme {
  const saved = localStorage.getItem(KEY);
  return saved === "light" || saved === "dark" ? saved : "system";
}

function paint() {
  const theme = savedTheme();
  document.documentElement.dataset.theme = theme === "system" ? (systemDark.matches ? "dark" : "light") : theme;
}

/** Barra de título, barra de estado, teclado y menús del sistema. */
function paintNative() {
  const theme = savedTheme();
  return api.setTheme(theme === "system" ? null : theme);
}

export function saveTheme(theme: Theme): Promise<void> {
  if (theme === "system") localStorage.removeItem(KEY);
  else localStorage.setItem(KEY, theme);
  paint();
  return paintNative();
}

export function startTheme() {
  systemDark.addEventListener("change", paint);
  paint();
  paintNative().catch((error: unknown) => console.warn("No se pudo aplicar el tema a la ventana", error));
}

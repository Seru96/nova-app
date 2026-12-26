/** Cómo dejó el usuario un panel, solo en este dispositivo. */
export function remembered(key: string, otherwise: boolean): boolean {
  // Las pruebas importan el estado sin navegador.
  const saved = globalThis.localStorage?.getItem(key) ?? null;
  return saved === null ? otherwise : saved === "true";
}

export const remember = (key: string, value: boolean) => localStorage.setItem(key, String(value));

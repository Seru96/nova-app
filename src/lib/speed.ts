/** «42,3 tokens/s», o nada si el modelo no ha dado el dato. */
export function speedText(tokensPerSecond: number | undefined): string | null {
  if (!tokensPerSecond || !Number.isFinite(tokensPerSecond)) return null;
  const digits = tokensPerSecond < 100 ? 1 : 0;
  return `${tokensPerSecond.toLocaleString("es-ES", { maximumFractionDigits: digits })} tokens/s`;
}

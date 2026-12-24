import type { ModelFit } from "./protocol";

const oneDecimal = new Intl.NumberFormat("es-ES", { maximumFractionDigits: 1 });
const whole = new Intl.NumberFormat("es-ES", { maximumFractionDigits: 0 });

export function formatGigabytes(bytes: number): string {
  const gigabytes = bytes / 1024 ** 3;
  return `${(gigabytes < 20 ? oneDecimal : whole).format(gigabytes)} GB`;
}

export function parameterText(count: number): string {
  // En español, «billion» son mil millones.
  return count >= 1e9 ? `${oneDecimal.format(count / 1e9)} mil millones de parámetros` : `${whole.format(count / 1e6)} millones de parámetros`;
}

export function compactNumber(value: number): string {
  if (value >= 1e6) return `${oneDecimal.format(value / 1e6)} M`;
  return value >= 10_000 ? `${whole.format(value / 1000)} mil` : whole.format(value);
}

export function fitText(fit: ModelFit, mixture: boolean): string {
  switch (fit) {
    case "gpu":
      return "Cabe en la gráfica: rápido";
    case "shared":
      // Los expertos que esperan en la RAM apenas frenan; las capas de un modelo denso, sí.
      return mixture ? "Se reparte entre la gráfica y la RAM" : "Se reparte entre la gráfica y la RAM: más lento";
    case "cpu":
      return "Solo con el procesador: lento";
    case "too_big":
      return "No cabe en este equipo";
  }
}

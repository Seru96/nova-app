/** Punto de la pantalla en píxeles de la ventana. */
export interface Point {
  x: number;
  y: number;
}

/** Cuánto se aparta la curva de la recta, como parte de la distancia. */
const BOW = 0.14;
const MAX_BOW = 110;

/** Arranca rápido y frena despacio al llegar, como una mano. */
export function ease(time: number): number {
  const t = Math.min(Math.max(time, 0), 1) ** 0.8;
  return t ** 3 * (10 - 15 * t + 6 * t ** 2);
}

/**
 * Dónde está la flecha en `time` (0–1) al ir de `from` a `to`. Al arrastrar va
 * recta y a velocidad constante, porque así mueve Nova el ratón de verdad.
 */
export function along(from: Point, to: Point, time: number, straight = false): Point {
  const dx = to.x - from.x;
  const dy = to.y - from.y;
  const distance = Math.hypot(dx, dy);
  if (time >= 1 || distance === 0) return to;
  const progress = straight ? Math.max(time, 0) : ease(time);
  // Lo que se aparta de la recta es cero en los dos extremos.
  const side = dx < 0 ? -1 : 1;
  const bow = straight ? 0 : side * Math.min(distance * BOW, MAX_BOW) * Math.sin(Math.PI * progress ** 0.85);
  return {
    x: from.x + dx * progress + (dy / distance) * bow,
    y: from.y + dy * progress - (dx / distance) * bow,
  };
}

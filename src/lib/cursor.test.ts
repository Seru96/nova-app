import { describe, expect, it } from "vitest";
import { along, ease } from "./cursor";

const from = { x: 100, y: 500 };
const to = { x: 900, y: 500 };

describe("recorrido de la flecha", () => {
  it("empieza y termina exactamente donde debe", () => {
    expect(along(from, to, 0)).toEqual(from);
    expect(along(from, to, 1)).toEqual(to);
    expect(along(from, to, 1.4)).toEqual(to);
    expect(along(to, to, 0.5)).toEqual(to);
  });

  it("acelera al salir y frena al llegar", () => {
    const step = (time: number) => ease(time + 0.05) - ease(time);
    expect(step(0)).toBeLessThan(step(0.4));
    expect(step(0.95)).toBeLessThan(step(0.4));
    for (let time = 0; time < 1; time += 0.05) expect(step(time)).toBeGreaterThanOrEqual(0);
  });

  it("se curva un poco, sin desviarse demasiado", () => {
    const heights = Array.from({ length: 50 }, (_, index) => Math.abs(along(from, to, index / 50).y - 500));
    expect(Math.max(...heights)).toBeGreaterThan(40);
    expect(Math.max(...heights)).toBeLessThanOrEqual(110);
  });

  it("al arrastrar va recta y a velocidad constante", () => {
    expect(along(from, to, 0.25, true)).toEqual({ x: 300, y: 500 });
  });
});

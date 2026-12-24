import { expect, it } from "vitest";
import { compactNumber, formatGigabytes, parameterText } from "./models";

it("escribe tamaños y cantidades en español", () => {
  expect(formatGigabytes(6.6 * 1024 ** 3)).toBe("6,6 GB");
  expect(formatGigabytes(33.2 * 1024 ** 3)).toBe("33 GB");
  expect(parameterText(35e9)).toBe("35 mil millones de parámetros");
  expect(parameterText(600e6)).toBe("600 millones de parámetros");
  expect([compactNumber(950), compactNumber(12_400), compactNumber(3_400_000)]).toEqual(["950", "12 mil", "3,4 M"]);
});

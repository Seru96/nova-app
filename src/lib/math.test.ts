import { expect, test } from "vitest";
import { normalizeMath } from "./math";

test("las fórmulas dentro de una frase", () => {
  expect(normalizeMath("Si \\(a^2\\) y $b_1$, entonces $$c$$ vale.")).toBe("Si $$a^2$$ y $$b_1$$, entonces $$c$$ vale.");
});

test("las fórmulas aparte llevan los dólares en su línea", () => {
  expect(normalizeMath("Queda:\n\\[ x = 1 \\]\nFin")).toBe("Queda:\n$$\nx = 1\n$$\nFin");
  expect(normalizeMath("$$x = 1$$")).toBe("$$\nx = 1\n$$");
  expect(normalizeMath("$$\nx = 1\n$$")).toBe("$$\nx = 1\n$$");
  expect(normalizeMath("- Paso:\n  $$x$$")).toBe("- Paso:\n  $$\n  x\n  $$");
  expect(normalizeMath("Vale \\[x\\] siempre")).toBe("Vale \n$$\nx\n$$\n siempre");
});

test("el dinero, las variables y el código se quedan igual", () => {
  for (const text of [
    "Cuesta $5 y luego $10.",
    "Entre $5-$10",
    "US$5 o US$6",
    "Son 5$ y 10$ más",
    "Escapado \\$x$",
    "Pon $HOME/bin:$PATH",
    "`$a$` y ``\\(b\\)``",
    "```sh\necho $a$ \\[x\\]\n```",
    "```\nsin cerrar $a$",
  ]) {
    expect(normalizeMath(text)).toBe(text);
  }
});

test("una fórmula a medio escribir espera", () => {
  expect(normalizeMath("Vale $x +")).toBe("Vale $x +");
  expect(normalizeMath("\\[ x")).toBe("\\[ x");
});

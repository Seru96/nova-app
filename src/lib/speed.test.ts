import { expect, it } from "vitest";
import { speedText } from "./speed";

it("enseña la velocidad solo si el modelo da el dato", () => {
  expect(speedText(42.34)).toBe("42,3 tokens/s");
  expect(speedText(181.6)).toBe("182 tokens/s");
  expect(speedText(undefined)).toBeNull();
  expect(speedText(0)).toBeNull();
});

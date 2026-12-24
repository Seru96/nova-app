import { describe, expect, it } from "vitest";
import { targetSize } from "./images";

describe("targetSize", () => {
  it("reduce las fotos sin deformarlas y no amplía las pequeñas", () => {
    expect(targetSize(4000, 1000)).toEqual({ width: 1568, height: 392 });
    expect(targetSize(300, 200)).toEqual({ width: 300, height: 200 });
    const phone = targetSize(4032, 3024);
    expect(phone.width * phone.height).toBeLessThanOrEqual(1_500_000);
    expect(phone.width / phone.height).toBeCloseTo(4 / 3, 2);
  });
});

import { describe, expect, it } from "vitest";
import { isImage, sizeText, targetSize } from "./attachments";

describe("targetSize", () => {
  it("reduce las fotos sin deformarlas y no amplía las pequeñas", () => {
    expect(targetSize(4000, 1000)).toEqual({ width: 1568, height: 392 });
    expect(targetSize(300, 200)).toEqual({ width: 300, height: 200 });
    const phone = targetSize(4032, 3024);
    expect(phone.width * phone.height).toBeLessThanOrEqual(1_500_000);
    expect(phone.width / phone.height).toBeCloseTo(4 / 3, 2);
  });
});

describe("isImage", () => {
  it("distingue fotos de archivos aunque el sistema no dé el tipo", () => {
    expect(isImage({ name: "foto.HEIC", type: "" })).toBe(true);
    expect(isImage({ name: "logo.svg", type: "image/svg+xml" })).toBe(false);
    expect(isImage({ name: "gastos.xlsx", type: "" })).toBe(false);
  });
});

describe("sizeText", () => {
  it("usa la unidad que toca", () => {
    expect([sizeText(12), sizeText(45_200), sizeText(2_340_000)]).toEqual(["12 bytes", "45 KB", "2,3 MB"]);
  });
});

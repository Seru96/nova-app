import { describe, expect, it } from "vitest";
import { fileName } from "../components/Artifact";
import { columnName, previewText, saveOptions, sheetPages, sheetText } from "./documents";

describe("documentos", () => {
  it("ofrece Excel solo si hay tablas", () => {
    const formats = (content: string) => saveOptions({ kind: "document", content }).map((option) => option.extension);
    expect(formats("# Hola\n\n---\n\nfin")).toEqual(["docx", "pdf", "md"]);
    expect(formats("| a | b |\n|---|--:|\n| 1 | 2 |")).toContain("xlsx");
    expect(formats("a | b\n--- | ---\n1 | 2")).toContain("xlsx");
    expect(saveOptions({ kind: "sheet", content: "" })).toEqual([]);
  });

  it("no convierte lo que ya está en ese formato", () => {
    expect(saveOptions({ kind: "pdf", content: "" }).map((option) => option.format)).toEqual([undefined, "docx"]);
  });

  it("pone la extensión que toca", () => {
    const word = { title: "informe.docx", kind: "word", language: null } as const;
    expect(fileName(word)).toBe("informe.docx");
    expect(fileName(word, "pdf")).toBe("informe.pdf");
    expect(fileName({ title: "Informe v1.2", kind: "document", language: null }, "docx")).toBe("Informe v1.2.docx");
  });

  it("lee las hojas y aguanta un contenido roto", () => {
    const [page] = sheetPages('{"sheets":[{"name":"A","rows":[["x",["1,5"]]],"total":[1,2]}],"more":0}');
    expect(sheetText(page!)).toBe("x\t1,5");
    expect(sheetPages("")).toEqual([]);
    expect([0, 25, 26, 702].map(columnName)).toEqual(["A", "Z", "AA", "AAA"]);
  });

  it("enseña los saltos de página como una línea", () => {
    expect(previewText("uno\n\\newpage\ndos")).toBe("uno\n\n---\n\ndos");
  });
});

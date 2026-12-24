import { describe, expect, it } from "vitest";
import { externalHosts, pageDocument, parseTable, readableCode, tablePage, viewerOf } from "./preview";

const view = (kind: Parameters<typeof viewerOf>[0]["kind"], title: string, content = "", language: string | null = null) =>
  viewerOf({ kind, title, content, language });

describe("vista previa", () => {
  it("elige la vista por lo que es, no solo por la etiqueta", () => {
    expect(view("code", "index.html")).toBe("page");
    expect(view("code", "Ventas", "a,b", "csv")).toBe("table");
    expect(view("code", "ventas.CSV")).toBe("table");
    expect(view("code", "Logo", "<svg/>", "svg")).toBe("svg");
    expect(view("diagram", "Logo", '<?xml version="1.0"?>\n<!-- a -->\n<svg viewBox="0 0 1 1"/>')).toBe("svg");
    expect(view("diagram", "Flujo", "flowchart TD\n A-->B")).toBe("mermaid");
    expect(view("diagram", "Dibujo", "+--+")).toBe("code");
    expect(view("document", "Notas de datos.csv", "# Hola")).toBe("docx");
    const note = { kind: "document", title: "Hola", language: null, content: "Texto" } as const;
    expect(viewerOf(note, true)).toBe("text");
    expect(viewerOf({ ...note, path: "hola.md" })).toBe("text");
    expect(view("word", "a.docx")).toBe("docx");
    expect(view("pdf", "a.pdf")).toBe("pdf");
    expect(view("email", "a")).toBe("text");
    expect(view("code", "app.py")).toBe("code");
  });

  it("lee tablas con comillas, saltos y distintos separadores", () => {
    expect(parseTable('\uFEFFa,b\r\n"x, ""y""","1\n2"\r\n')).toEqual([["a", "b"], ['x, "y"', "1\n2"]]);
    expect(parseTable("mes;total\nenero;1,5")).toEqual([["mes", "total"], ["enero", "1,5"]]);
    expect(parseTable("a\tb\n\n1\t")).toEqual([["a", "b"], ["1", ""]]);
    expect(parseTable("")).toEqual([]);
  });

  it("completa las filas cortas y recorta las tablas enormes", () => {
    expect(tablePage("a,b\n-3.5").rows).toEqual([["a", "b"], [["-3.5"], ""]]);
    const long = tablePage(`n\n${"1\n".repeat(900)}`);
    expect(long.rows).toHaveLength(500);
    expect(long.total).toEqual([901, 1]);
  });

  it("no cambia el modo de dibujo de la página", () => {
    const page = pageDocument('<!-- a --><!DOCTYPE html>\n<html lang="es"><head><title>x</title>');
    expect(page).toMatch(/^<!-- a --><!DOCTYPE html>\n<html lang="es"><head><script>/);
    expect(pageDocument("<header>x</header>")).toMatch(/^<script>[\s\S]*<header>x<\/header>$/);
  });

  it("avisa de lo que la página cargaría de internet, no de sus enlaces", () => {
    const html = `<a href="https://nada.es">x</a><script src="https://cdn.tailwindcss.com"></script>
      <link href="//fonts.googleapis.com/css2" rel="stylesheet"><style>a{background:url(https://img.es/a.png)}</style>`;
    expect(externalHosts(html)).toEqual(["cdn.tailwindcss.com", "fonts.googleapis.com", "img.es"]);
    expect(externalHosts('<a href="https://nada.es">x</a>')).toEqual([]);
  });

  it("ordena el JSON de una línea y respeta el resto", () => {
    expect(readableCode('{"a":1}', "json", "x")).toBe('{\n  "a": 1\n}');
    expect(readableCode("{roto", null, "x.json")).toBe("{roto");
  });
});

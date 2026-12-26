import type { Artifact, ArtifactKind } from "./protocol";

/** Un número o una fecha va dentro de una lista: se alinea a la derecha. */
export type SheetCell = string | [string];

export interface SheetPage {
  name: string;
  rows: SheetCell[][];
  /** Filas y columnas que tiene la hoja, aunque aquí no estén todas. */
  total: [number, number];
}

export type DocumentFormat = "docx" | "pdf" | "xlsx";

/** Una forma de guardar un artefacto. Sin `format`, tal como está. */
export interface SaveOption {
  label: string;
  extension: string;
  format?: DocumentFormat;
}

/** Documentos que existen como archivo en el Nodo Cerebro. */
export const isFile = (kind: ArtifactKind) => kind === "word" || kind === "pdf" || kind === "sheet";

/** Se edita tal como está escrito. Un documento sin archivo se edita como Word. */
export const isPlainText = ({ kind, path }: Pick<Artifact, "kind" | "path">) =>
  !isFile(kind) && kind !== "image" && (kind !== "document" || path !== undefined);

export function sheetPages(content: string): SheetPage[] {
  try {
    return (JSON.parse(content) as { sheets?: SheetPage[] }).sheets ?? [];
  } catch {
    return [];
  }
}

export const cellText = (cell: SheetCell) => (typeof cell === "string" ? cell : cell[0]);

/** Para pegarlo en otra hoja de cálculo. */
export const sheetText = (page: SheetPage) =>
  page.rows.map((row) => row.map((cell) => cellText(cell).replace(/\s+/g, " ")).join("\t")).join("\n");

export function columnName(index: number): string {
  let name = "";
  for (let rest = index + 1; rest > 0; rest = Math.floor((rest - 1) / 26)) {
    name = String.fromCharCode(65 + ((rest - 1) % 26)) + name;
  }
  return name;
}

const word: SaveOption = { label: "Word (.docx)", extension: "docx", format: "docx" };
const pdf: SaveOption = { label: "PDF (.pdf)", extension: "pdf", format: "pdf" };
const excel: SaveOption = { label: "Excel, solo las tablas (.xlsx)", extension: "xlsx", format: "xlsx" };

/** La primera opción es la habitual. Con una sola no hace falta menú. */
export function saveOptions({ kind, content }: Pick<Artifact, "kind" | "content">): SaveOption[] {
  // La línea de guiones que separa la cabecera del resto de una tabla.
  const tables = /^\s*\|?\s*:?-+:?\s*\|[\s:|-]*$/m.test(content);
  if (kind === "word") return [{ ...word, format: undefined }, pdf];
  if (kind === "pdf") return [{ ...pdf, format: undefined }, word];
  if (kind === "document") {
    return [word, pdf, ...(tables ? [excel] : []), { label: "Texto con formato (.md)", extension: "md" }];
  }
  return [];
}

/** Un salto de página se ve como una línea. */
export const previewText = (content: string) => content.replace(/^[ \t]*\\newpage[ \t]*$/gm, "\n---\n");

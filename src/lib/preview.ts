import type { SheetPage } from "./documents";
import type { Artifact } from "./protocol";

/** Cómo se enseña un artefacto, sea cual sea la etiqueta que le haya puesto el modelo. */
export type Viewer = "docx" | "pdf" | "page" | "svg" | "mermaid" | "table" | "text" | "image" | "sheet" | "code";

const isSvg = (content: string) => /^\s*(<\?xml[^>]*>\s*)?(<!--[\s\S]*?-->\s*)*(<!doctype svg[^>]*>\s*)?<svg[\s>]/i.test(content);
const isMermaid = (content: string) =>
  /^\s*(---[\s\S]*?---\s*)?(%%.*\s+)*(graph|flowchart|sequenceDiagram|classDiagram|stateDiagram|erDiagram|gantt|pie|mindmap|timeline|journey|gitGraph|quadrantChart|xychart|sankey|block|architecture|kanban|C4\w+)\b/.test(content);

export function viewerOf({ kind, language, title, content, path }: Pick<Artifact, "kind" | "language" | "title" | "content" | "path">, writing = false): Viewer {
  if (kind === "image" || kind === "sheet") return kind;
  if (kind === "word" || (kind === "document" && !path)) return writing ? "text" : "docx";
  if (kind === "pdf") return "pdf";
  if (kind === "email") return "text";
  if (kind === "html") return "page";
  const extension = /\.([a-z0-9]{1,8})$/i.exec(title)?.[1];
  // Manda el lenguaje: un título como «Notas de datos.csv» puede ser de un documento.
  const format = (language || (kind === "document" ? "" : extension) || "").toLowerCase();
  if (format === "html" || format === "htm") return "page";
  if (format === "csv" || format === "tsv") return "table";
  if (format === "svg" || (kind === "diagram" && isSvg(content))) return "svg";
  if (format === "mermaid" || format === "mmd" || (kind === "diagram" && isMermaid(content))) return "mermaid";
  if (kind === "document" || format === "markdown" || format === "md") return "text";
  return "code";
}

/** Lo que se ve distinto de como está escrito. */
export const hasSource = (viewer: Viewer) => viewer === "page" || viewer === "svg" || viewer === "mermaid" || viewer === "table";

// ------------------------------------------------------------------ Tablas ---

const MAX_ROWS = 500;
const MAX_COLUMNS = 50;

/** El separador que más se repite en la primera línea, sin contar lo que va entre comillas. */
function separator(text: string): string {
  const line = text.replace(/"(?:[^"]|"")*"/g, "").split(/\r?\n/).find((row) => row.trim()) ?? "";
  const count = (mark: string) => line.split(mark).length;
  // En España el decimal es la coma: a igualdad, gana el punto y coma.
  return ["\t", ";", "|", ","].reduce((best, mark) => (count(mark) > count(best) ? mark : best), ";");
}

export function parseTable(content: string): string[][] {
  const text = content.replace(/^\uFEFF/, "");
  const mark = separator(text);
  const rows: string[][] = [];
  let row: string[] = [];
  let cell = "";
  let quoted = false;
  const endRow = () => {
    row.push(cell);
    if (row.length > 1 || cell.trim() !== "") rows.push(row);
    row = [];
    cell = "";
  };
  for (let at = 0; at < text.length; at++) {
    const letter = text[at]!;
    if (quoted) {
      if (letter !== '"') cell += letter;
      else if (text[at + 1] === '"') cell += text[++at];
      else quoted = false;
    } else if (letter === '"' && cell.trim() === "") {
      cell = "";
      quoted = true;
    } else if (letter === mark) {
      row.push(cell);
      cell = "";
    } else if (letter === "\n") {
      endRow();
    } else if (letter !== "\r") {
      cell += letter;
    }
  }
  endRow();
  return rows;
}

const isNumber = (cell: string) => /^\s*[-+]?[€$£]?\s?\d[\d.,\s]*\s?[%€$£]?\s*$/.test(cell);

export function tablePage(content: string): SheetPage {
  const rows = parseTable(content);
  const columns = rows.reduce((most, row) => Math.max(most, row.length), 0);
  const shown = Math.min(columns, MAX_COLUMNS);
  return {
    name: "",
    rows: rows.slice(0, MAX_ROWS).map((row) =>
      Array.from({ length: shown }, (_, index) => {
        const cell = row[index] ?? "";
        return isNumber(cell) ? [cell] : cell;
      }),
    ),
    total: [rows.length, columns],
  };
}

// ----------------------------------------------------------------- Páginas ---

/**
 * En una página aislada, usar `localStorage` es un error que detiene el programa.
 * Se sustituye por uno que dura lo que dure la vista previa.
 */
const storage = `<script>(() => {
  for (const name of ["localStorage", "sessionStorage"]) {
    try { window[name]; continue; } catch {}
    const data = new Map();
    const methods = {
      getItem: (key) => data.get(String(key)) ?? null,
      setItem: (key, value) => void data.set(String(key), String(value)),
      removeItem: (key) => void data.delete(String(key)),
      clear: () => data.clear(),
      key: (index) => [...data.keys()][index] ?? null,
    };
    Object.defineProperty(window, name, { value: new Proxy(methods, {
      get: (target, key) => key === "length" ? data.size : target[key] ?? data.get(key),
      set: (_, key, value) => (data.set(String(key), String(value)), true),
      deleteProperty: (_, key) => (data.delete(key), true),
      has: (target, key) => key in target || data.has(key),
      ownKeys: () => [...data.keys()],
      getOwnPropertyDescriptor: (_, key) =>
        data.has(key) ? { value: data.get(key), enumerable: true, configurable: true, writable: true } : undefined,
    }) });
  }
})()</script>`;

export function pageDocument(html: string): string {
  // Detrás de la cabecera: delante del «doctype» cambiaría cómo se dibuja la página.
  const gap = "(?:\\s|<!--[\\s\\S]*?-->)*";
  const start = new RegExp(`^${gap}(?:<!doctype[^>]*>)?${gap}(?:<html\\b[^>]*>)?${gap}(?:<head\\b[^>]*>)?`, "i").exec(html)?.[0] ?? "";
  return start + storage + html.slice(start.length);
}

export const svgDocument = (svg: string) =>
  `<!doctype html><meta charset="utf-8"><style>html,body{height:100%;margin:0}body{display:grid;place-items:center;padding:16px;box-sizing:border-box}svg{display:block;max-width:100%;max-height:100%}</style>${svg}`;

/** Servidores de los que la página intenta cargar algo: en la vista previa no hay red. */
export function externalHosts(html: string): string[] {
  const loaded = [
    /<(?:script|img|iframe|source|audio|video)\b[^>]*?\ssrc\s*=\s*["']?((?:https?:)?\/\/[^"'\s>]+)/gi,
    /<link\b(?=[^>]*\brel\s*=\s*["']?stylesheet)[^>]*?\shref\s*=\s*["']?((?:https?:)?\/\/[^"'\s>]+)/gi,
    /(?:@import\s+(?:url\()?|\burl\()\s*["']?((?:https?:)?\/\/[^"')\s]+)/gi,
    /\b(?:from|import|fetch\()\s*["'`](https?:\/\/[^"'`\s]+)/g,
  ];
  const hosts = loaded.flatMap((pattern) =>
    [...html.matchAll(pattern)].flatMap(([, address]) => {
      try {
        return [new URL(address!, "https://nova.invalid").hostname];
      } catch {
        return [];
      }
    }),
  );
  return [...new Set(hosts)];
}

/** El JSON escrito en una sola línea no se puede leer. */
export function readableCode(content: string, language: string | null, title: string): string {
  if (language?.toLowerCase() !== "json" && !/\.json$/i.test(title)) return content;
  if (content.trim().includes("\n")) return content;
  try {
    return JSON.stringify(JSON.parse(content), null, 2);
  } catch {
    return content;
  }
}

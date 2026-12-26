import { isFile } from "./documents";
import type { Artifact } from "./protocol";

const extensions: Record<string, string> = {
  rust: "rs", python: "py", typescript: "ts", tsx: "tsx", javascript: "js", jsx: "jsx", powershell: "ps1",
  bash: "sh", shell: "sh", json: "json", css: "css", sql: "sql", swift: "swift", yaml: "yml", toml: "toml",
  html: "html", svg: "svg", csv: "csv", tsv: "tsv", mermaid: "mmd", markdown: "md", xml: "xml", java: "java", go: "go", c: "c", cpp: "cpp", csharp: "cs",
};

export function fileName({ title, kind, language, content = "" }: Pick<Artifact, "title" | "kind" | "language"> & { content?: string }, extension?: string): string {
  const base = title.replace(/[\\/:*?"<>|\u0000-\u001f]+/g, "-").trim().slice(0, 80) || "nova";
  // La copia del chat puede tener otro formato que la original.
  if (kind === "image") return `${base.replace(/\.[a-z0-9]{1,5}$/i, "")}.${extension ?? (content.startsWith("data:image/png") ? "png" : "jpg")}`;
  // Un documento se llama como su archivo, que ya trae la extensión.
  if (extension) return `${isFile(kind) ? base.replace(/\.[a-z0-9]{1,5}$/i, "") : base}.${extension}`;
  if (/\.[a-z0-9]{1,5}$/i.test(base)) return base;
  const usual =
    kind === "html" ? "html" : kind === "code" || kind === "diagram" ? extensions[language?.toLowerCase() ?? ""] ?? "txt" : "md";
  return `${base}.${usual}`;
}

/** Extensión de la imagen original si está en el disco: el chat solo lleva una copia reducida. */
export function originalImage({ kind, path }: Pick<Artifact, "kind" | "path">): string | undefined {
  return kind === "image" ? path?.match(/\.([a-z0-9]{1,5})$/i)?.[1]?.toLowerCase() : undefined;
}

const plain = (text: string) => text.normalize("NFD").replace(/\p{M}/gu, "").toLowerCase();

/** Si un título contiene lo buscado, sin mirar tildes ni mayúsculas. */
export const matches = (title: string, search: string) => plain(title).includes(plain(search.trim()));

/**
 * Deja las fórmulas como las entiende `remark-math`: `$$…$$` en una línea y, si van
 * aparte, con los `$$` en líneas propias. Los modelos también escriben `\(…\)`, `\[…\]` y `$…$`.
 */
const MATH = new RegExp(
  [
    // Lo que no se toca: código y dólares escapados.
    /(```[\s\S]*?(?:```|$)|~~~[\s\S]*?(?:~~~|$)|``[\s\S]*?``|`[^`\n]*`|\\\$)/,
    /\\\[([\s\S]+?)\\\]/,
    /\\\(([^\n]+?)\\\)/,
    /\$\$([\s\S]+?)\$\$/,
    // Un solo dólar también es dinero: pegado a la fórmula y sin letra ni cifra detrás.
    /\$(?![\s$])((?:\\.|[^\\$\n`])*?(?:\\.|[^\\$\s`]))\$(?![\p{L}\p{N}_$])/u,
  ]
    .map((part) => part.source)
    .join("|"),
  "gu",
);

/** Sangría de una fórmula aparte, para que siga dentro de su lista. */
const LINE_START = /^\s*(?:(?:[-*+]|\d+[.)])\s+)?/;

export function normalizeMath(text: string): string {
  if (!/\$|\\[([]/.test(text)) return text;
  return text.replace(MATH, (whole: string, code?: string, block?: string, inline?: string, double?: string, single?: string, at = 0) => {
    if (code !== undefined) return whole;
    if (inline !== undefined) return "$$" + inline.trim() + "$$";
    if (single !== undefined) return /[\p{L}\p{N}]/u.test(text[at - 1] ?? "") ? whole : "$$" + single + "$$";
    const before = text.slice(text.lastIndexOf("\n", at - 1) + 1, at);
    const after = text.slice(at + whole.length).split("\n", 1)[0]!.trim();
    const start = LINE_START.exec(before)![0];
    const alone = start === before && after === "";
    if (double !== undefined && (!alone || /^\s*\n[\s\S]*\n\s*$/.test(double))) return whole;
    const indent = " ".repeat(start.length);
    const formula = (block ?? double)!.trim().split("\n").map((line) => indent + line.trim());
    return [
      start === before ? "" : "\n" + indent,
      "$$\n", formula.join("\n"), "\n", indent, "$$",
      after ? "\n" + indent : "",
    ].join("");
  });
}

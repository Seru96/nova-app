import katex from "katex";
import "katex/dist/katex.min.css";
import { useMemo } from "react";

/** Una fórmula de LaTeX. KaTeX escapa el texto y, sin `trust`, no carga nada de fuera. */
export default function Formula({ tex, block }: { tex: string; block: boolean }) {
  const html = useMemo(() => katex.renderToString(tex, { displayMode: block, throwOnError: false, strict: "ignore", trust: false }), [tex, block]);
  return <span className={block ? "block overflow-x-auto overflow-y-hidden py-1" : undefined} dangerouslySetInnerHTML={{ __html: html }} />;
}

import { lazy, memo, type ReactNode, Suspense } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import remarkMath from "remark-math";
import { api } from "../lib/api";
import { normalizeMath } from "../lib/math";
import { useStore } from "../store";
import { CopyButton } from "./ui";

const Formula = lazy(() => import("./Formula"));

/** Lo que React Markdown cuenta de un `<pre>`: su único hijo es el `<code>`. */
interface CodeNode {
  children: { properties?: { className?: unknown }; children?: { value?: string }[] }[];
}

/** Un bloque de código o una fórmula aparte, con su botón de copiar. */
function Block({ node, children }: { node?: CodeNode; children?: ReactNode }) {
  const code = node?.children[0];
  const text = code?.children?.[0]?.value?.replace(/\n$/, "") ?? "";
  const names = Array.isArray(code?.properties?.className) ? code.properties.className.map(String) : [];
  const language = names.find((name) => name.startsWith("language-"))?.slice("language-".length);
  if (language === "math") {
    return (
      <div className="formula">
        <div className="min-w-0 flex-1">
          <Suspense fallback={<code>{text}</code>}>
            <Formula tex={text} block />
          </Suspense>
        </div>
        <CopyButton label="Copiar la fórmula en LaTeX" text={text} />
      </div>
    );
  }
  return (
    <div className="code">
      <div className="flex items-center justify-between pl-4 text-sm text-soft">
        <span>{language ?? "Texto"}</span>
        <CopyButton label="Copiar el código" text={text}>Copiar</CopyButton>
      </div>
      <pre>{children}</pre>
    </div>
  );
}

/** Texto del modelo. Sin HTML incrustado ni imágenes remotas: podrían filtrar datos. */
export const Markdown = memo(function Markdown({ text }: { text: string }) {
  return (
    <div className="prose">
      <ReactMarkdown
        remarkPlugins={[remarkGfm, [remarkMath, { singleDollarTextMath: false }]]}
        components={{
          a: ({ href, children }) => (
            <a
              href={href}
              title={href}
              onClick={(event) => {
                event.preventDefault();
                if (href) void useStore.getState().attempt(() => api.openExternal(href));
              }}
            >
              {children}
            </a>
          ),
          img: ({ alt }) => <span className="text-soft">[Imagen{alt ? `: ${alt}` : ""}]</span>,
          table: ({ children }) => (
            <div className="table">
              <table>{children}</table>
            </div>
          ),
          pre: ({ node, children }) => <Block node={node as CodeNode | undefined}>{children}</Block>,
          code: ({ className, children }) =>
            className?.includes("math-inline") ? (
              <Suspense fallback={<code>{children}</code>}>
                <Formula tex={String(children)} block={false} />
              </Suspense>
            ) : (
              <code className={className}>{children}</code>
            ),
        }}
      >
        {normalizeMath(text)}
      </ReactMarkdown>
    </div>
  );
});

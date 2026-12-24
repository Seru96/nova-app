import { memo } from "react";
import ReactMarkdown from "react-markdown";
import remarkGfm from "remark-gfm";
import { api } from "../lib/api";
import { useStore } from "../store";

/** Texto del modelo. Sin HTML incrustado ni imágenes remotas: podrían filtrar datos. */
export const Markdown = memo(function Markdown({ text }: { text: string }) {
  return (
    <div className="prose">
      <ReactMarkdown
        remarkPlugins={[remarkGfm]}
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
        }}
      >
        {text}
      </ReactMarkdown>
    </div>
  );
});

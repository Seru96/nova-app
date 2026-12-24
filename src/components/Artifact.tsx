import { Check, Copy, Download, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import type { Artifact } from "../lib/protocol";
import { useStore } from "../store";
import { Markdown } from "./Markdown";
import { IconButton } from "./ui";

export const kindNames: Record<Artifact["kind"], string> = {
  code: "Código",
  document: "Documento",
  html: "Página",
  email: "Correo",
  diagram: "Diagrama",
  image: "Imagen",
};

const extensions: Record<string, string> = {
  rust: "rs", python: "py", typescript: "ts", tsx: "tsx", javascript: "js", jsx: "jsx", powershell: "ps1",
  bash: "sh", shell: "sh", json: "json", css: "css", sql: "sql", swift: "swift", yaml: "yml", toml: "toml",
  html: "html", svg: "svg", java: "java", go: "go", c: "c", cpp: "cpp", csharp: "cs",
};

/** Solo se enseñan las imágenes que ha preparado Nova, nunca una dirección remota. */
export function imageSource({ kind, content }: Pick<Artifact, "kind" | "content">): string | null {
  return kind === "image" && /^data:image\/(png|jpeg);base64,/.test(content) ? content : null;
}

export function fileName({ title, kind, language, content = "" }: Pick<Artifact, "title" | "kind" | "language"> & { content?: string }): string {
  const base = title.replace(/[\\/:*?"<>|\u0000-\u001f]+/g, "-").trim().slice(0, 80) || "nova";
  // La imagen guardada puede tener otro formato que la original.
  if (kind === "image") return `${base.replace(/\.[a-z0-9]{1,5}$/i, "")}.${content.startsWith("data:image/png") ? "png" : "jpg"}`;
  if (/\.[a-z0-9]{1,5}$/i.test(base)) return base;
  const extension =
    kind === "html" ? "html" : kind === "code" || kind === "diagram" ? extensions[language?.toLowerCase() ?? ""] ?? "txt" : "md";
  return `${base}.${extension}`;
}

/** La sirve Nova en un origen aislado: ni red ni acceso a la aplicación. */
function Preview({ artifact }: { artifact: Artifact }) {
  const attempt = useStore((state) => state.attempt);
  const [url, setUrl] = useState<string>();
  useEffect(() => {
    let current = true;
    void attempt(() => api.previewPage(artifact.content)).then((page) => current && setUrl(page));
    return () => {
      current = false;
    };
  }, [artifact.content, attempt]);
  return url && <iframe title={artifact.title} sandbox="allow-scripts" src={url} className="h-full w-full bg-white" />;
}

export function ArtifactPanel({ artifact, writing }: { artifact: Artifact; writing: boolean }) {
  const openArtifact = useStore((state) => state.openArtifact);
  const attempt = useStore((state) => state.attempt);
  const notify = useStore((state) => state.notify);
  const ios = useStore((state) => state.info?.platform === "ios");
  const [source, setSource] = useState(false);
  const [copied, setCopied] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  const isSvg = artifact.kind === "diagram" && /^\s*<svg[\s>]/i.test(artifact.content);
  const image = imageSource(artifact);
  const visual = artifact.kind === "html" || isSvg;
  const showPreview = visual && !writing && !source;

  useEffect(() => {
    if (writing && following.current && scroller.current) {
      scroller.current.scrollTop = scroller.current.scrollHeight;
    }
  }, [writing, artifact.content]);

  const copy = () =>
    attempt(async () => {
      await navigator.clipboard.writeText(artifact.content);
      setCopied(true);
      setTimeout(() => setCopied(false), 1500);
    });

  const download = () =>
    attempt(async () => {
      const name = await api.saveArtifact(fileName(artifact), artifact.content);
      notify("info", ios ? `Guardado en Archivos, en la carpeta Nova: ${name}` : `Guardado en Descargas: ${name}`);
    });

  return (
    <section aria-label={artifact.title} className="flex h-full min-w-0 flex-col bg-card">
      <header className="flex items-center gap-1 border-b border-line py-2 pr-2 pl-4">
        <div className="mr-auto min-w-0">
          <h2 className="truncate text-sm font-semibold">{artifact.title}</h2>
          <p className="text-xs text-soft">
            {writing ? "Escribiendo…" : kindNames[artifact.kind]}
            {artifact.language && !writing ? `, ${artifact.language}` : ""}
          </p>
        </div>
        {visual && !writing && (
          <button type="button" onClick={() => setSource(!source)} className="min-h-10 rounded-lg px-3 text-sm text-soft hover:bg-hover hover:text-ink">
            {source ? "Ver resultado" : "Ver código"}
          </button>
        )}
        {artifact.kind !== "image" && (
          <IconButton label={copied ? "Copiado" : "Copiar"} onClick={() => void copy()}>
            {copied ? <Check size={18} /> : <Copy size={18} />}
          </IconButton>
        )}
        <IconButton label="Guardar archivo" onClick={() => void download()} disabled={writing}>
          <Download size={18} />
        </IconButton>
        <IconButton label="Cerrar" onClick={() => openArtifact(null)}>
          <X size={18} />
        </IconButton>
      </header>
      <div
        ref={scroller}
        onScroll={({ currentTarget: box }) => {
          following.current = box.scrollHeight - box.scrollTop - box.clientHeight < 60;
        }}
        className="min-h-0 flex-1 overflow-auto"
      >
        {showPreview ? (
          <Preview artifact={artifact} />
        ) : artifact.kind === "image" ? (
          <div className="grid min-h-full place-items-center p-5">
            {image && <img src={image} alt={artifact.title} className="max-h-full max-w-full rounded-lg" />}
          </div>
        ) : artifact.kind === "document" || artifact.kind === "email" ? (
          <div className="mx-auto max-w-2xl px-5 py-6">
            <Markdown text={artifact.content} />
          </div>
        ) : (
          <pre className="px-4 py-4 font-mono text-[13px] leading-relaxed">
            <code>{artifact.content}</code>
          </pre>
        )}
      </div>
    </section>
  );
}

import { Download, ExternalLink, Maximize, Minimize, X } from "./icons";
import { Component, lazy, Suspense, type ReactNode, useEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import { isFile, previewText, saveOptions, type SaveOption, sheetPages, sheetText } from "../lib/documents";
import { fileName, originalImage } from "../lib/names";
import { drawMermaid } from "../lib/mermaid";
import { externalHosts, hasSource, pageDocument, readableCode, svgDocument, tablePage, type Viewer, viewerOf } from "../lib/preview";
import type { Artifact } from "../lib/protocol";
import { useSheetDrag } from "../lib/sheet";
import { useStore } from "../store";
import { SaveMenu, SheetView } from "./Documents";
import { Markdown } from "./Markdown";
import { CopyButton, Grabber, IconButton } from "./ui";
import { TextEditor } from "./TextEditor";
import { VersionPicker } from "./VersionPicker";
import { useArtifactEdit } from "./useArtifactEdit";

const WordView = lazy(() => import("./WordView"));
const PdfView = lazy(() => import("./PdfView"));

class DocumentBoundary extends Component<{ children: ReactNode; failed: () => void }> {
  state = { broken: false };
  static getDerivedStateFromError() { return { broken: true }; }
  componentDidCatch() { this.props.failed(); }
  render() { return this.state.broken ? null : this.props.children; }
}

const viewerNames: Partial<Record<Viewer, string>> = { page: "Página", svg: "Imagen SVG", mermaid: "Diagrama", table: "Tabla" };

export function kindName(artifact: Artifact): string {
  const name = viewerNames[viewerOf(artifact)] ?? kindNames[artifact.kind];
  return name === "Código" && artifact.language ? `${name}, ${artifact.language}` : name;
}

const kindNames: Record<Artifact["kind"], string> = {
  code: "Código",
  document: "Documento",
  html: "Página",
  email: "Correo",
  diagram: "Diagrama",
  image: "Imagen",
  word: "Word",
  pdf: "PDF",
  sheet: "Excel",
};

/** Solo se enseñan las imágenes que ha preparado Nova, nunca una dirección remota. */
export function imageSource({ kind, content }: Pick<Artifact, "kind" | "content">): string | null {
  return kind === "image" && /^data:image\/(png|jpeg);base64,/.test(content) ? content : null;
}

/** La sirve Nova en un origen aislado: ni red ni acceso a la aplicación. */
function Preview({ title, html }: { title: string; html: string }) {
  const attempt = useStore((state) => state.attempt);
  const [url, setUrl] = useState<string>();
  useEffect(() => {
    let current = true;
    void attempt(() => api.previewPage(html)).then((page) => current && setUrl(page));
    return () => {
      current = false;
    };
  }, [html, attempt]);
  return url && <iframe title={title} sandbox="allow-scripts" src={url} className="block h-full w-full bg-white" />;
}

function PagePreview({ artifact }: { artifact: Artifact }) {
  const html = artifact.preview ?? artifact.content;
  const page = useMemo(() => pageDocument(html), [html]);
  const hosts = useMemo(() => externalHosts(html), [html]);
  return (
    <div className="flex h-full flex-col">
      <div className="min-h-0 flex-1">
        <Preview title={artifact.title} html={page} />
      </div>
      {hosts.length > 0 && (
        <p className="border-t border-line px-4 py-2 text-sm break-words text-soft">
          La vista previa no usa internet, así que puede verse incompleta. Falta lo que la página carga de {hosts.slice(0, 3).join(", ")}
          {hosts.length > 3 ? ` y ${hosts.length - 3} más` : ""}.
        </p>
      )}
    </div>
  );
}

function MermaidPreview({ title, text }: { title: string; text: string }) {
  const [drawn, setDrawn] = useState<{ svg?: string; failed?: boolean }>({});
  useEffect(() => {
    let current = true;
    drawMermaid(text).then(
      (svg) => current && setDrawn({ svg }),
      () => current && setDrawn({ failed: true }),
    );
    return () => {
      current = false;
    };
  }, [text]);
  if (drawn.failed) {
    return (
      <>
        <p className="border-b border-line px-4 py-2 text-sm text-soft">El diagrama tiene un error y no se puede dibujar. Este es su código:</p>
        <Code text={text} />
      </>
    );
  }
  return drawn.svg && <Preview title={title} html={svgDocument(drawn.svg)} />;
}

const Code = ({ text }: { text: string }) => (
  <pre className="px-4 py-4 font-mono text-[13px] leading-relaxed">
    <code>{text}</code>
  </pre>
);

export function ArtifactPanel({ artifact, writing, large, onLarge }: {
  artifact: Artifact;
  writing: boolean;
  /** Ocupa toda la ventana. Solo hace falta donde el panel comparte sitio con el chat. */
  large: boolean;
  onLarge: (large: boolean) => void;
}) {
  const openArtifact = useStore((state) => state.openArtifact);
  const attempt = useStore((state) => state.attempt);
  const notify = useStore((state) => state.notify);
  const ios = useStore((state) => state.info?.platform === "ios");
  const local = useStore((state) => state.connection?.state === "connected" && state.connection.mode === "local");
  const [sheet, setSheet] = useState(0);
  const [source, setSource] = useState(false);
  const scroller = useRef<HTMLDivElement>(null);
  const following = useRef(true);
  const edit = useArtifactEdit(artifact);
  const writingText = edit.text && edit.editing;
  const drag = useSheetDrag(() => openArtifact(null));
  const viewer = edit.editing && !edit.text ? "docx" : viewerOf(artifact, writing);
  const image = imageSource(artifact);
  const file = isFile(artifact.kind);
  const pages = useMemo(() => (artifact.kind === "sheet" ? sheetPages(artifact.content) : []), [artifact.kind, artifact.content]);
  // Una versión nueva puede tener menos hojas.
  const page = Math.min(sheet, Math.max(pages.length - 1, 0));
  const options = saveOptions(artifact);
  const visual = hasSource(viewer);
  const shown: Viewer = visual && (writing || source) ? "code" : viewer;
  const table = useMemo(() => (shown === "table" ? [tablePage(artifact.content)] : []), [shown, artifact.content]);
  // Un programa se ejecutaría al abrirlo: esos solo se miran aquí.
  const opens = file || (artifact.path !== undefined && viewer !== "code" && viewer !== "mermaid");

  useEffect(() => {
    if (writing && following.current && scroller.current) {
      scroller.current.scrollTop = scroller.current.scrollHeight;
    }
  }, [writing, artifact.content]);

  const download = (option?: SaveOption) =>
    attempt(async () => {
      const current = await edit.beforeDownload();
      if (!current) return;
      const wanted = fileName(current, option?.extension);
      const format = current.kind === "word" && option?.format === "docx" ? undefined : option?.format;
      const copy = () => api.saveArtifact(wanted, current.content);
      const original = originalImage(current);
      const name =
        (isFile(current.kind) && option?.extension !== "md") || format
          ? await api.saveDocument(current.id, wanted, format)
          : original
            ? // Si han borrado o movido el original, queda la copia del chat.
              await api.saveDocument(current.id, fileName(current, original)).catch(copy)
            : await copy();
      notify("info", ios ? `Guardado en Archivos, en la carpeta Nova: ${name}` : `Guardado en Descargas: ${name}`);
    });

  return (
    <section aria-label={artifact.title} className="flex h-full min-w-0 flex-col bg-card">
      <header {...drag} className="relative flex touch-none items-center justify-between gap-1 border-b border-line px-2 pt-3 pb-2 lg:min-h-15 lg:touch-auto lg:py-2 lg:pl-5">
        <Grabber />
        <div className={edit.editing ? "mr-auto hidden min-w-0 sm:block" : "mr-auto min-w-0"}>
          <h2 title={artifact.path} className="truncate text-sm font-semibold">{artifact.title}</h2>
          <p className="text-xs text-soft">
            {writing ? "Escribiendo…" : kindName(artifact)}
          </p>
        </div>
        {(edit.text ? !writing || edit.editing : viewer === "docx" && !edit.broken) && edit.controls}
        {visual && !writing && !writingText && (
          <button type="button" onClick={() => setSource(!source)} className="min-h-10 rounded-lg px-3 text-sm text-soft hover:bg-hover hover:text-ink">
            {source ? "Ver resultado" : "Ver código"}
          </button>
        )}
        {artifact.kind !== "image" && (
          <CopyButton label="Copiar" text={() => edit.draft() ?? (pages[page] ? sheetText(pages[page]) : artifact.content)} />
        )}
        {opens && local && !writing && !edit.editing && (
          <IconButton label="Abrir en su aplicación" onClick={() => void attempt(() => api.openDocument(artifact.id))}>
            <ExternalLink size={18} />
          </IconButton>
        )}
        {options.length > 1 ? (
          <SaveMenu options={options} disabled={writing} onSave={(option) => void download(option)} />
        ) : (
          <IconButton label="Guardar archivo" onClick={() => void download()} disabled={writing}>
            <Download size={18} />
          </IconButton>
        )}
        <IconButton label={large ? "Volver al tamaño normal" : "Ver en grande"} className="max-lg:hidden" onClick={() => onLarge(!large)}>
          {large ? <Minimize size={18} /> : <Maximize size={18} />}
        </IconButton>
        <IconButton label="Cerrar" className="order-first lg:order-none" onClick={() => openArtifact(null)}>
          <X size={20} />
        </IconButton>
      </header>
      {edit.notice}
      {edit.restore && <VersionPicker id={artifact.id} onPick={({ id }) => void edit.restore?.(id)} />}
      {edit.dialog}
      <div
        inert={edit.busy}
        ref={scroller}
        onScroll={({ currentTarget: box }) => {
          following.current = box.scrollHeight - box.scrollTop - box.clientHeight < 60;
        }}
        className="min-h-0 flex-1 overflow-auto"
      >
        {writingText ? (
          <TextEditor {...edit.textProps} prose={viewer === "text"} large={large} />
        ) : shown === "docx" || shown === "pdf" ? (
          edit.broken ? (
            <div className="mx-auto max-w-2xl px-5 py-6">
              <p className="mb-4 text-sm text-soft">
                {shown === "pdf" ? "No se puede abrir el PDF. Puede estar dañado o tener contraseña." :
                  "No se han podido abrir las páginas de Word. Comprueba la conexión o el archivo."}
              </p>
              <Markdown text={previewText(artifact.content)} />
            </div>
          ) : (
            <DocumentBoundary key={edit.version} failed={edit.failed}>
              <Suspense fallback={<p className="p-4 text-soft">Abriendo el documento…</p>}>
                {shown === "docx" ? <WordView {...edit.props} /> : <PdfView id={artifact.id} failed={edit.failed} />}
              </Suspense>
            </DocumentBoundary>
          )
        ) : shown === "page" ? (
          <PagePreview artifact={artifact} />
        ) : shown === "svg" ? (
          <Preview title={artifact.title} html={svgDocument(artifact.content)} />
        ) : shown === "mermaid" ? (
          <MermaidPreview title={artifact.title} text={artifact.content} />
        ) : shown === "table" ? (
          <SheetView pages={table} active={0} onSelect={() => {}} />
        ) : shown === "image" ? (
          <div className="flex h-full items-center justify-center p-5">
            {image && <img src={image} alt={artifact.title} className="max-h-full max-w-full rounded-lg object-contain" />}
          </div>
        ) : shown === "sheet" ? (
          !writing && <SheetView pages={pages} active={page} onSelect={setSheet} />
        ) : shown === "text" ? (
          <div className={`mx-auto px-5 py-6 ${large ? "max-w-3xl text-lg" : "max-w-2xl"}`}>
            <Markdown text={previewText(artifact.content)} />
          </div>
        ) : (
          <Code text={writing ? artifact.content : readableCode(artifact.content, artifact.language, artifact.title)} />
        )}
      </div>
    </section>
  );
}

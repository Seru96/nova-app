import { packagedFonts } from "@docx-editor.dev/fonts";
import { es } from "@docx-editor.dev/i18n/es";
import { DocxEditor, LocaleProvider, useDocxEditor, useEditorCommand, useEditorState, useFonts } from "@docx-editor.dev/react";
import "@docx-editor.dev/react/styles.css";
import { AlignCenter, AlignJustify, AlignLeft, AlignRight, Bold, Italic, List, ListOrdered, Redo2, Table, Underline, Undo2 } from "lucide-react";
import { useEffect, useState, type RefObject } from "react";
import { api } from "../lib/api";
import type { Artifact } from "../lib/protocol";

export type Serialize = () => Promise<{ base: string; base64: string }>;

interface Props {
  artifact: Artifact;
  editing: boolean;
  serialize: RefObject<Serialize | null>;
  changed: () => void;
  ready: (ready: boolean) => void;
  failed: () => void;
}

const commands = [
  ["history.undo", "Deshacer", Undo2], ["history.redo", "Rehacer", Redo2],
  ["text.bold", "Negrita", Bold], ["text.italic", "Cursiva", Italic], ["text.underline", "Subrayado", Underline],
  ["list.bullet", "Viñetas", List], ["list.numbered", "Numeración", ListOrdered],
  ["alignment.left", "Alinear a la izquierda", AlignLeft], ["alignment.center", "Centrar", AlignCenter],
  ["alignment.right", "Alinear a la derecha", AlignRight], ["alignment.justify", "Justificar", AlignJustify],
  [{ type: "insertTable", rows: 2, cols: 2 }, "Insertar tabla de 2 × 2", Table],
] as const;

function Tool({ tool: [command, label, Icon] }: { tool: typeof commands[number] }) {
  const { execute, isActive, isEnabled } = useEditorCommand(command);
  return (
    <button title={label} aria-label={label} aria-pressed={isActive} disabled={!isEnabled}
      className="grid size-11 shrink-0 place-items-center rounded-lg hover:bg-hover aria-pressed:bg-hover disabled:opacity-40"
      onMouseDown={(event) => event.preventDefault()} onClick={() => execute()}>
      <Icon size={18} />
    </button>
  );
}

function Toolbar() {
  const editor = useDocxEditor();
  const style = useEditorCommand("styles.style");
  return (
    <div role="toolbar" aria-label="Formato" className="flex shrink-0 items-center overflow-x-auto [scrollbar-width:thin] border-b border-line px-1">
      {commands.slice(0, 2).map((tool) => <Tool key={tool[1]} tool={tool} />)}
      <select aria-label="Estilo de párrafo" className="h-11 max-w-32 shrink-0 bg-card text-sm"
        value={style.value ?? "Normal"} onChange={(event) => {
          editor?.exec({ type: "setParagraphStyle", styleId: event.target.value });
          editor?.focus();
        }}>
        <option value="Normal">Normal</option>
        <option value="Title">Título</option>
        {[1, 2, 3].map((level) => <option key={level} value={`Heading${level}`}>Título {level}</option>)}
      </select>
      {commands.slice(2).map((tool) => <Tool key={tool[1]} tool={tool} />)}
    </div>
  );
}

async function hash(bytes: ArrayBuffer) {
  const sum = await crypto.subtle.digest("SHA-256", bytes);
  return Array.from(new Uint8Array(sum), (byte) => byte.toString(16).padStart(2, "0")).join("");
}

function Session({ serialize, ready, failed, base }: Pick<Props, "serialize" | "ready" | "failed"> & { base: string }) {
  const editor = useDocxEditor();
  const error = useEditorState((state) => state.parseError);
  const loading = useEditorState((state) => state.isLoading || state.isOpening);
  useEffect(() => {
    if (error) failed();
    if (!editor || error || loading || !base) return;
    serialize.current = async () => {
      const bytes = new Uint8Array(await editor.save());
      const chunks = [];
      for (let i = 0; i < bytes.length; i += 24576) chunks.push(btoa(String.fromCharCode(...bytes.subarray(i, i + 24576))));
      return { base, base64: chunks.join("") };
    };
    ready(true);
    return () => {
      serialize.current = null;
      ready(false);
    };
  }, [editor, error, loading, base, serialize, ready, failed]);
  return loading ? <p className="p-3 text-sm text-soft">Abriendo el documento…</p> : null;
}

const bundled = packagedFonts();
const fit = { type: "fit", fit: "pageWidth", maxZoom: 1 } as const;

export default function WordView({ artifact, editing, changed, ...session }: Props) {
  const fonts = useFonts(bundled);
  const [file, setFile] = useState<{ bytes: ArrayBuffer; base: string }>();
  const { failed } = session;
  const { id, kind, content } = artifact;
  useEffect(() => {
    let current = true;
    const draft = kind === "document";
    void api.readDocument(id, draft ? "docx" : undefined).then(async (bytes) => {
      const base = crypto.subtle ? await hash(draft ? new TextEncoder().encode(content).buffer : bytes) : "";
      if (current) setFile({ bytes, base });
    }).catch(() => current && failed());
    return () => { current = false; };
  }, [id, kind, content, failed]);

  if (!file) return <p className="p-4 text-soft">Abriendo el documento…</p>;
  return (
    <LocaleProvider i18n={es}>
      <DocxEditor.Root document={file.bytes} locale="es-ES" fonts={fonts} mode={editing ? "edit" : "view"}
        zoomMode={fit} colorMode="light" onChange={(change) => { if (editing && !change.source) changed(); }}>
        <div className="flex h-full w-full flex-col">
          <Session {...session} base={file.base} />
          {editing && <Toolbar />}
          <div className="min-h-0 flex-1">
            <DocxEditor.Viewport className="h-full w-full" style={{ width: "100%", height: "100%" }}>
              <DocxEditor.Content />
            </DocxEditor.Viewport>
          </div>
        </div>
      </DocxEditor.Root>
    </LocaleProvider>
  );
}

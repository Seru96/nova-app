import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import type { Artifact } from "../lib/protocol";
import { isPlainText } from "../lib/documents";
import { errorText, mayEdit, mayEditText, useStore } from "../store";
import type { Serialize } from "./WordView";
import { Button } from "./ui";

const show = (saved: Artifact) =>
  useStore.setState(({ brain }) => ({
    brain: { ...brain, artifacts: { ...brain.artifacts, [saved.id]: saved } },
    artifactId: saved.id,
  }));

export function useArtifactEdit(artifact: Artifact) {
  const text = isPlainText(artifact);
  const deviceOnly = useStore(({ brain }) =>
    brain.conversations.some((item) => item.id === artifact.conversation_id && item.on_device));
  const allowed = useStore(({ brain }) => (text ? mayEditText : mayEdit)(brain.protocol, deviceOnly));
  const keepsVersions = useStore(({ brain }) => mayEditText(brain.protocol, deviceOnly));
  const [opened, setOpened] = useState<Artifact>();
  const [ready, setReady] = useState(false);
  const [generation, reset] = useState(0);
  const [dialog, ask] = useState<"leave" | "conflict">();
  const [busy, setBusy] = useState(false);
  const dirty = useRef(false);
  const serialize = useRef<Serialize | null>(null);
  const draft = useRef("");
  const pending = useRef<(() => void) | null>(null);
  const version = (opened ?? artifact).updated_at + ":" + generation;
  const [broken, setBroken] = useState("");
  const failed = useCallback(() => setBroken(version), [version]);

  const finish = useCallback(() => {
    useStore.setState({ leaveEditor: null });
    dirty.current = false;
    ask(undefined);
    setOpened(undefined);
    reset((n) => n + 1);
    const next = pending.current;
    pending.current = null;
    next?.();
  }, []);

  useLayoutEffect(() => {
    if (!opened) return;
    useStore.setState({ leaveEditor: (next) => {
      if (busy) return;
      pending.current = next;
      if (dirty.current) ask("leave");
      else finish();
    } });
    return () => useStore.setState({ leaveEditor: null });
  }, [opened, finish, busy]);

  const editing = !!opened;
  useLayoutEffect(() => {
    if (!editing) return;
    void api.setEditing(true).catch(() => {});
    return () => void api.setEditing(false).catch(() => {});
  }, [editing]);

  /** Lo que ha cambiado mientras tanto se conserva: el Word nuevo va aparte y del texto queda la versión anterior. */
  async function send(id: string, base: string, conflict: boolean) {
    if (text) return api.updateText(id, base, draft.current, conflict);
    const word = await serialize.current!();
    return api.updateWord(id, word.base, word.base64, conflict);
  }

  async function save(conflict = false) {
    if (!opened || (!text && !serialize.current) || busy) return;
    if (text && !dirty.current) {
      finish();
      return opened;
    }
    setBusy(true);
    ask(undefined);
    try {
      const saved = await send(opened.id, opened.updated_at, conflict);
      show(saved);
      finish();
      return saved;
    } catch (error) {
      const message = errorText(error);
      if (message.includes("El documento ha cambiado en el ordenador desde que lo abriste")) ask("conflict");
      else {
        pending.current = null;
        useStore.getState().notify("error", message);
      }
    } finally {
      setBusy(false);
    }
  }

  /** Vuelve a un Word anterior. Lo que se estuviera escribiendo se guarda antes, como una versión más. */
  async function restore(version: number) {
    const current = dirty.current ? await save() : opened;
    if (!current) return;
    setBusy(true);
    const back = await useStore.getState().attempt(() => api.restoreVersion(current.id, version));
    setBusy(false);
    if (!back) return;
    show(back);
    finish();
    useStore.getState().notify("info", "Versión recuperada. La de antes sigue en la lista.");
  }

  const conflict = dialog === "conflict";
  const resume = () => { pending.current = null; ask(undefined); };
  return {
    text, editing, version, failed, broken: !opened && (deviceOnly || broken === version), busy,
    props: { artifact: opened ?? artifact, editing: !!opened, ready: setReady, failed, serialize,
      changed: () => { dirty.current = true; } },
    textProps: {
      artifact: opened ?? artifact,
      changed: (value: string) => { draft.current = value; dirty.current = true; },
      save: () => void save(),
    },
    /** Lo que hay escrito ahora, si se está cambiando. */
    draft: () => (text && editing && dirty.current ? draft.current : undefined),
    restore: !text && editing && keepsVersions ? restore : undefined,
    beforeDownload: () => dirty.current ? save() : artifact,
    controls: opened ? (
      <>
        <Button variant="primary" disabled={busy} onClick={() => save()}>Guardar</Button>
        <Button variant="ghost" disabled={busy} onClick={() => useStore.getState().navigate(() => {})}>Cancelar</Button>
      </>
    ) : allowed && (text || ready) && <Button onClick={() => setOpened(artifact)}>Editar</Button>,
    notice: opened && opened.updated_at !== artifact.updated_at &&
      <p className="p-2 text-sm text-soft">Hay una versión nueva en el ordenador. Sigues editando la que abriste.</p>,
    dialog: dialog && (
      <dialog ref={(node) => { if (node && !node.open) node.showModal(); }} onCancel={resume}
        aria-labelledby="edit-question" className="m-auto max-w-sm rounded-xl border border-line bg-card p-5 text-ink shadow-lg backdrop:bg-black/40">
        <h2 id="edit-question" className="mb-4 font-semibold">
          {conflict ? "Ha cambiado en el ordenador mientras lo editabas" : "¿Guardar los cambios?"}
        </h2>
        {conflict && text && <p className="-mt-2 mb-4 text-sm text-soft">Si guardas lo tuyo, lo otro queda en las versiones anteriores.</p>}
        <div className="flex flex-wrap gap-2">
          <Button variant="primary" onClick={() => save(conflict)}>{!conflict ? "Guardar" : text ? "Guardar lo mío" : "Guardar como copia"}</Button>
          <Button onClick={finish}>{conflict ? "Descartar lo mío" : "Descartar"}</Button>
          <Button variant="ghost" onClick={resume}>Seguir editando</Button>
        </div>
      </dialog>
    ),
  };
}

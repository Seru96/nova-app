import { useCallback, useLayoutEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import type { Artifact } from "../lib/protocol";
import { errorText, mayEdit, useStore } from "../store";
import type { Serialize } from "./WordView";
import { Button } from "./ui";

export function useWordEdit(artifact: Artifact) {
  const deviceOnly = useStore(({ brain }) =>
    brain.conversations.some((item) => item.id === artifact.conversation_id && item.on_device));
  const allowed = useStore(({ brain }) => mayEdit(brain.protocol, deviceOnly));
  const [opened, setOpened] = useState<Artifact>();
  const [ready, setReady] = useState(false);
  const [generation, reset] = useState(0);
  const [dialog, ask] = useState<"leave" | "conflict">();
  const [busy, setBusy] = useState(false);
  const dirty = useRef(false);
  const serialize = useRef<Serialize | null>(null);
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

  async function save(copy = false) {
    if (!opened || !serialize.current || busy) return;
    setBusy(true);
    ask(undefined);
    try {
      const { base, base64 } = await serialize.current();
      const saved = await api.updateWord(opened.id, base, base64, copy);
      useStore.setState(({ brain }) => ({
        brain: { ...brain, artifacts: { ...brain.artifacts, [saved.id]: saved } },
        artifactId: saved.id,
      }));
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

  const conflict = dialog === "conflict";
  const resume = () => { pending.current = null; ask(undefined); };
  return {
    version, failed, broken: !opened && (deviceOnly || broken === version), busy,
    props: { artifact: opened ?? artifact, editing: !!opened, ready: setReady, failed, serialize,
      changed: () => { dirty.current = true; } },
    beforeDownload: () => dirty.current ? save() : artifact,
    controls: opened ? (
      <>
        <Button variant="primary" disabled={busy} onClick={() => save()}>Guardar</Button>
        <Button variant="ghost" disabled={busy} onClick={() => useStore.getState().navigate(() => {})}>Cancelar</Button>
      </>
    ) : allowed && ready && <Button onClick={() => setOpened(artifact)}>Editar</Button>,
    notice: opened && opened.updated_at !== artifact.updated_at &&
      <p className="p-2 text-sm text-soft">Hay una versión nueva en el ordenador. Sigues editando la que abriste.</p>,
    dialog: dialog && (
      <dialog ref={(node) => { if (node && !node.open) node.showModal(); }} onCancel={resume}
        aria-labelledby="word-question" className="m-auto max-w-sm rounded-xl border border-line bg-card p-5 text-ink shadow-lg backdrop:bg-black/40">
        <h2 id="word-question" className="mb-4 font-semibold">
          {conflict ? "Ha cambiado en el ordenador mientras lo editabas" : "¿Guardar los cambios?"}
        </h2>
        <div className="flex flex-wrap gap-2">
          <Button variant="primary" onClick={() => save(conflict)}>{conflict ? "Guardar como copia" : "Guardar"}</Button>
          <Button onClick={finish}>{conflict ? "Descartar lo mío" : "Descartar"}</Button>
          <Button variant="ghost" onClick={resume}>Seguir editando</Button>
        </div>
      </dialog>
    ),
  };
}

import { useCallback, useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { formatGigabytes } from "../lib/models";
import type { ModelFolder, Settings } from "../lib/protocol";
import { errorText, useStore } from "../store";
import { Check } from "./icons";
import { InlineConfirmation } from "./SettingsFields";
import { Button, Spinner } from "./ui";

/** Los modelos que el usuario guarda en sus carpetas del ordenador. */
export function OwnModels({ local, engine, onChanged }: {
  /** Se está en el propio ordenador: solo ahí se puede abrir el selector de archivos. */
  local: boolean;
  engine: Settings["engine"];
  onChanged: () => Promise<void>;
}) {
  const attempt = useStore((state) => state.attempt);
  const notify = useStore((state) => state.notify);
  const [folders, setFolders] = useState<ModelFolder[] | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [busy, setBusy] = useState(false);
  const sequence = useRef(0);

  const refresh = useCallback(async () => {
    const current = ++sequence.current;
    try {
      const found = await api.modelFolders();
      if (current !== sequence.current) return;
      setFolders(found);
      setError(null);
    } catch (failure) {
      if (current === sequence.current) setError(errorText(failure));
    }
  }, []);

  useEffect(() => {
    void refresh();
    // Al volver de copiar un modelo a la carpeta, ya tiene que estar en la lista.
    const again = () => void refresh();
    window.addEventListener("focus", again);
    return () => {
      sequence.current++;
      window.removeEventListener("focus", again);
    };
  }, [refresh]);

  async function change(action: () => Promise<unknown>) {
    setBusy(true);
    const done = await attempt(async () => {
      await action();
      return true;
    });
    await Promise.all([refresh(), onChanged()]);
    setBusy(false);
    return done === true;
  }

  const addFolder = () => change(async () => {
    for (const path of await api.pickPaths(true)) await api.addModelFolder(path);
  });
  const addFile = () => change(async () => {
    const [path] = await api.pickModel();
    if (!path) return;
    await api.addModelFile(path);
    notify("info", "Modelo añadido. Es el que usa Nova ahora.");
  });

  return (
    <div className="min-w-0 space-y-4 border-t border-line pt-5">
      <h3 className="text-sm font-semibold text-ink">Tus modelos</h3>
      <p className="text-sm leading-5 text-soft">
        Usa modelos GGUF que ya tienes en el ordenador, sin internet. Los que pongas en la carpeta que elijas aparecen
        solos en el chat. Nova no los copia, no los cambia ni los borra.
        {!local && " La carpeta se elige desde Nova en ese ordenador."}
      </p>
      {local && (
        <div className="flex flex-wrap gap-2">
          <Button disabled={busy} onClick={addFolder}>Elegir carpeta…</Button>
          <Button variant="ghost" disabled={busy} onClick={addFile}>Añadir un archivo…</Button>
        </div>
      )}
      {error && <p role="alert" className="text-sm text-bad">{error}</p>}
      {!folders && !error && <Spinner label="Buscando modelos…" />}
      {folders?.map((folder) => (
        <div key={folder.path} className="min-w-0 space-y-3 rounded-lg border border-line p-3">
          <p className="text-sm break-all">{folder.path}</p>
          {folder.problem && <p className="text-sm text-warn">{folder.problem}</p>}
          {!folder.problem && !folder.models.length && (
            <p className="text-sm text-soft">Aún no hay modelos GGUF en esta carpeta.</p>
          )}
          {folder.models.length > 0 && (
            <ul className="divide-y divide-line">
              {folder.models.map((model) => {
                const active = model.path === engine.model_path && engine.policy !== "cloud";
                return (
                  <li key={model.path} className="flex min-w-0 items-center gap-3 py-2">
                    <div className="min-w-0 flex-1">
                      <p className="text-sm font-medium break-all">{model.name}</p>
                      <p className={`text-xs leading-5 ${model.problem ? "text-warn" : "text-soft"}`}>
                        {model.problem ?? `${formatGigabytes(model.size_bytes)}${model.mmproj ? " · Con archivo de visión" : ""}`}
                      </p>
                    </div>
                    {active ? (
                      <span className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-good">
                        <Check size={14} aria-hidden />Activo
                      </span>
                    ) : !model.problem && (
                      <Button aria-label={`Usar ${model.name}`} disabled={busy}
                        onClick={() => change(() => api.chooseModel(`local:${model.path}`))}>Usar</Button>
                    )}
                  </li>
                );
              })}
            </ul>
          )}
          {local && (
            <InlineConfirmation
              label="Quitar carpeta"
              question="Nova dejará de buscar modelos en esta carpeta. No se borra nada."
              confirmLabel="Quitar"
              disabled={busy}
              onConfirm={() => change(() => api.removeModelFolder(folder.path))}
            />
          )}
        </div>
      ))}
    </div>
  );
}

import { useEffect, useMemo, useRef, useState } from "react";
import { api } from "../lib/api";
import { formatGigabytes } from "../lib/models";
import type { DeviceCloudState, LocalModel, LocalModels } from "../lib/protocol";
import { useStore } from "../store";
import { Check } from "./icons";
import { ModelSearch, phonePlace } from "./ModelSearch";
import { InlineConfirmation } from "./SettingsFields";
import { Button, Section, Spinner } from "./ui";

/** Los modelos GGUF que el usuario guarda en su iPhone o iPad. */
export function DeviceOwnModels({ cloud, local }: { cloud: DeviceCloudState; local: LocalModels }) {
  const attempt = useStore((state) => state.attempt);
  const refreshDevice = useStore((state) => state.refreshDevice);
  const answering = useStore((state) => state.brain.activeRuns.some((id) => id.startsWith("device-")));
  const [busy, setBusy] = useState(false);
  const [downloading, setDownloading] = useState<string | null>(null);
  const downloads = useStore((state) => state.brain.downloads);
  const { device } = cloud.apple;
  const place = useMemo(() => phonePlace(device), [device]);
  const blocked = busy || answering;

  // Al volver de otra app ya la actualiza `wake`, en la tienda.
  useEffect(() => void attempt(refreshDevice), [attempt, refreshDevice]);

  // Al terminar o pararse una descarga cambia la lista.
  const finished = local.pending.filter((item) => item.active && downloads[item.id]?.done).map((item) => item.id).join("\n");
  const seen = useRef("");
  useEffect(() => {
    if (finished && finished !== seen.current) void attempt(refreshDevice);
    seen.current = finished;
  }, [finished, attempt, refreshDevice]);

  async function change(action: () => Promise<unknown>) {
    setBusy(true);
    const done = await attempt(async () => {
      await action();
      return true;
    });
    await attempt(refreshDevice);
    setBusy(false);
    return done === true;
  }

  const use = (id: string) => change(async () => {
    await api.deviceSetModel("local", id);
    await api.deviceChoose("local");
  });
  const addFile = () => change(async () => {
    const id = await api.deviceLocalPick(false);
    if (!id) return;
    const { local: found } = await api.deviceCloudState();
    const model = found?.sources.flatMap((source) => source.models).find((item) => item.id === id);
    // Si no cabe o va justo, queda en la lista con el motivo y decide el usuario.
    if (!model || model.problem || model.warning) return;
    await api.deviceSetModel("local", id);
    await api.deviceChoose("local");
  });
  const download = async (id: string) => {
    setDownloading(id);
    await change(() => api.deviceLocalDownload(id));
    setDownloading(null);
  };

  function action(model: LocalModel) {
    if (cloud.engine === "local" && cloud.models.local === model.id && !model.problem) {
      return (
        <span className="inline-flex shrink-0 items-center gap-1 text-xs font-medium text-good">
          <Check size={14} aria-hidden />Activo
        </span>
      );
    }
    if (downloading === model.id) return <Spinner label="Descargando…" />;
    if (model.away) {
      return <Button aria-label={`Descargar ${model.name}`} disabled={busy} onClick={() => download(model.id)}>Descargar</Button>;
    }
    if (model.problem) return null;
    if (model.warning) {
      return (
        <InlineConfirmation label="Usar" question="¿Usarlo de todos modos?" confirmLabel="Usar"
          disabled={blocked} onConfirm={() => use(model.id)} />
      );
    }
    return <Button aria-label={`Usar ${model.name}`} disabled={blocked} onClick={() => use(model.id)}>Usar</Button>;
  }

  return (
    <Section
      title={`Modelos en este ${device}`}
      hint={`Elige cualquier modelo GGUF que tengas en Archivos y funcionará dentro del ${device}, sin internet y sin tu ordenador. Nova lo usa donde está: no lo copia, no lo cambia ni lo borra. También puedes descargar otros desde aquí.`}
    >
      <p className="text-sm text-soft">
        {local.room > 0
          ? `Ahora Nova puede usar ${formatGigabytes(local.room)} de memoria. Un modelo cabe si su archivo ocupa bastante menos, porque también hace falta sitio para la conversación.`
          : `iOS no dice cuánta memoria queda. Cierra Nova y vuelve a abrirla.`}
      </p>
      <div className="flex flex-wrap gap-2">
        <Button disabled={blocked} onClick={() => change(() => api.deviceLocalPick(true))}>Elegir carpeta…</Button>
        <Button variant="ghost" disabled={blocked} onClick={addFile}>Añadir un archivo…</Button>
        <Button variant="ghost" disabled={busy} onClick={() => change(async () => {})}>Actualizar</Button>
      </div>
      {local.light.length > 0 && (
        <div className="min-w-0 rounded-lg border border-line p-3">
          <h3 className="text-sm font-semibold text-ink">Ligeros para empezar</h3>
          <ul className="divide-y divide-line">
            {local.light.map((model) => (
              <li key={model.repo} className="flex min-w-0 items-center gap-3 py-2">
                <div className="min-w-0 flex-1">
                  <p className="text-sm font-medium">{model.name}</p>
                  <p className="text-xs leading-5 text-soft">{formatGigabytes(model.size_bytes)} · {model.description}</p>
                </div>
                <Button aria-label={`Descargar ${model.name}`} disabled={busy}
                  onClick={() => change(() => api.deviceInstallModel(model.repo, model.variant))}>Descargar</Button>
              </li>
            ))}
          </ul>
        </div>
      )}
      {local.pending.map((item) => {
        const progress = downloads[item.id];
        const live = item.active && progress && !progress.done ? progress.received : item.received;
        const received = Math.min(live, item.size_bytes);
        return (
          <div key={item.id} className="min-w-0 space-y-2 rounded-lg border border-line p-3">
            <p className="text-sm font-medium break-all">{item.name}</p>
            <progress className="block h-2 w-full accent-accent" aria-label={`Descarga de ${item.name}`}
              max={item.size_bytes} value={received} />
            <p className="text-xs text-soft">
              {formatGigabytes(received)} de {formatGigabytes(item.size_bytes)}
              {item.active ? ` · ${Math.floor((received / item.size_bytes) * 100)} %. Deja Nova abierta.` : " · A medias"}
            </p>
            {!item.active && progress?.error && <p role="alert" className="text-sm break-words text-bad">{progress.error}</p>}
            {item.active ? (
              <Button onClick={() => attempt(() => api.devicePauseModel(item.id))}>Pausar</Button>
            ) : (
              <div className="flex flex-wrap gap-2">
                <Button disabled={busy} onClick={() => change(() => api.deviceResumeModel(item.id))}>Continuar</Button>
                <InlineConfirmation label="Descartar" question="Se borrará lo que se ha descargado." confirmLabel="Borrar"
                  disabled={busy} onConfirm={() => change(() => api.deviceDeleteModel(item.id))} />
              </div>
            )}
          </div>
        );
      })}
      <ModelSearch place={place} onInstalled={refreshDevice} />
      {local.sources.map((source) => (
        <div key={source.id} className="min-w-0 space-y-3 rounded-lg border border-line p-3">
          <p className="text-sm break-all">{source.name}</p>
          {source.problem && <p className="text-sm text-warn">{source.problem}</p>}
          {!source.problem && !source.models.length && (
            <p className="text-sm text-soft">
              {source.id === "nova"
                ? "Los modelos GGUF que pongas en esta carpeta de Archivos aparecen aquí solos. También los que descargues con el buscador."
                : "Aún no hay modelos GGUF en esta carpeta."}
            </p>
          )}
          {source.models.length > 0 && (
            <ul className="divide-y divide-line">
              {source.models.map((model) => (
                <li key={model.id} className="flex min-w-0 flex-wrap items-center gap-3 py-2">
                  <div className="min-w-0 flex-1 basis-48">
                    <p className="text-sm font-medium break-all">{model.name}</p>
                    <p className={`text-xs leading-5 ${model.problem || model.warning ? "text-warn" : "text-soft"}`}>
                      {formatGigabytes(model.size_bytes)}
                      {model.problem ? ` · ${model.problem}` : model.warning ? ` · ${model.warning}` : " · Cabe"}
                    </p>
                  </div>
                  {action(model)}
                  {model.own && (
                    <InlineConfirmation label="Borrar"
                      question={`Se borrará del ${device} y se liberarán ${formatGigabytes(model.size_bytes)}. Para recuperarlo habrá que descargarlo otra vez.`}
                      confirmLabel="Borrar archivo" disabled={blocked}
                      onConfirm={() => change(() => api.deviceDeleteModel(model.id))} />
                  )}
                </li>
              ))}
            </ul>
          )}
          {source.id !== "nova" && (
            <InlineConfirmation
              label={source.file ? "Quitar archivo" : "Quitar carpeta"}
              question="Desaparece de esta lista. No se borra nada."
              confirmLabel="Quitar"
              disabled={blocked}
              onConfirm={() => change(() => api.deviceLocalRemove(source.id))}
            />
          )}
        </div>
      ))}
      <p className="text-sm text-soft">
        Mientras contesta, deja Nova abierta: iOS no permite usar el modelo en segundo plano. Gasta batería y el {device} puede
        calentarse.
      </p>
    </Section>
  );
}

import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { ImageSettings, ImageStatus, SecretName, SettingsReply } from "../lib/protocol";
import { hasPhotos, savesPhotos, setSavesPhotos } from "../lib/photos";
import { errorText, useStore } from "../store";
import { InlineConfirmation, SecretField } from "./SettingsFields";
import { Button, Field, inputClass, Section, Toggle } from "./ui";

interface Props {
  images: ImageSettings;
  reply: SettingsReply;
  onChange: (images: ImageSettings) => void;
  onSaved: (name: SecretName, saved: boolean) => void;
}

export function ImagesSection({ images, reply, onChange, onSaved }: Props) {
  const event = useStore((state) => state.brain.downloads["images-local"]);
  const [deleted, setDeleted] = useState<typeof event | undefined>();
  const progress = event === deleted ? undefined : event;
  const [status, setStatus] = useState<ImageStatus>();
  const [error, setError] = useState("");
  const [revision, refresh] = useState(0);
  const local = status?.local;
  const info = useStore((state) => state.info);
  const [photos, setPhotos] = useState(savesPhotos);

  useEffect(() => {
    let active = true;
    api.images().then(
      (value) => { if (active) setStatus(value); },
      (reason) => { if (active) setError(errorText(reason)); },
    );
    return () => { active = false; };
  }, [reply, progress?.done, progress?.done ? progress : null, revision]);

  async function act(action: () => Promise<void>) {
    setError("");
    try {
      await action();
      if (action === api.deleteImages) setDeleted(event);
      refresh((n) => n + 1);
      return true;
    } catch (reason) {
      setError(errorText(reason));
      return false;
    }
  }

  return (
    <Section title="Imágenes">
      <div className="min-w-0 space-y-4">
        <Field label="Con qué se crean" hint="Automático usa primero el motor local si está instalado.">
          <select className={inputClass + " min-w-0"} value={images.source}
            onChange={(event) => onChange({ ...images, source: event.currentTarget.value as ImageSettings["source"] })}>
            <option value="auto">Automático</option>
            <option value="local">En este ordenador</option>
            <option value="openai">OpenAI</option>
            <option value="gemini">Gemini</option>
          </select>
        </Field>
        {hasPhotos(info) && (
          <Toggle label="Guardar en Fotos" checked={photos}
            hint={`Las imágenes que pidas desde este ${info?.platform === "macos" ? "Mac" : "dispositivo"} se añaden a su app Fotos. Nova no puede ver las demás.`}
            onChange={(on) => { setSavesPhotos(on); setPhotos(on); }} />
        )}
        {status?.problem && <p className="text-sm leading-5 text-warn">{status.problem}</p>}
        <div className="min-w-0 space-y-2 border-t border-line pt-4">
          <h3 className="text-sm font-medium text-ink">Motor local · FLUX.2 klein 4B</h3>
          {local?.supported ? (
            <>
              <p className="text-sm text-soft">
                Gratis · 5,3 GB. Mientras crea una imagen, tu modelo sale de la memoria. La respuesta siguiente tardará algo más.
              </p>
              {local.downloading ? (
                <>
                  <progress aria-label="Descarga del motor local" className="block h-2 w-full accent-accent" max={progress?.total || 1}
                    value={progress?.done || !progress?.total ? undefined : progress.received} />
                  <p className="text-sm text-soft break-all">
                    {progress && !progress.done ? progress.file + " · " + Math.floor(progress.received / 1e6) + " MB" : "Preparando la descarga…"}
                  </p>
                  <Button onClick={() => act(api.pauseImages)}>Pausar</Button>
                </>
              ) : (
                <div className="flex flex-wrap items-center gap-2">
                  {local.installed ? <span className="text-sm text-soft">Instalado</span> :
                    <Button variant="primary" onClick={() => act(api.installImages)}>
                      {progress?.done && progress.file ? "Continuar" : "Instalar"}
                    </Button>}
                  {(local.installed || (progress?.done && progress.file)) && (
                    <InlineConfirmation label="Borrar" question="¿Borro el motor local y sus modelos?"
                      confirmLabel="Borrar" onConfirm={() => act(api.deleteImages)} />
                  )}
                </div>
              )}
            </>
          ) : local && <p className="text-sm text-soft">Disponible en Windows x64 y Mac con Apple Silicon y macOS 26 o posterior.</p>}
          {(error || progress?.error) && <p className="break-all text-sm text-bad">{error || progress?.error}</p>}
        </div>
        <p className="border-t border-line pt-4 text-sm leading-5 text-warn">
          Con la nube, cada imagen puede costar dinero en tu cuenta de OpenAI o Google. La API de Gemini no tiene uso gratuito para imágenes.
        </p>
        {(["openai", "gemini"] as const).map((provider) => {
          const label = provider === "openai" ? "OpenAI" : "Gemini";
          const secret = `${provider}_api_key` as const;
          const model = `${provider}_model` as const;
          return (
            <div key={provider} className="min-w-0 space-y-2">
              {provider === "openai" && reply.settings.engine.openai_base_url !== "https://api.openai.com/v1" ? (
                <p className="text-sm text-warn">
                  La clave de OpenAI corresponde a otro servidor. Restaura la dirección de serie en Modelo antes de guardar tu clave de OpenAI.
                </p>
              ) : (
                <SecretField name={secret} label={`Clave de ${label}`} saved={reply.secrets[secret]} onSaved={onSaved} />
              )}
              <Field label={`Modelo de imágenes de ${label}`}>
                <input className={inputClass + " min-w-0"} value={images[model]} spellCheck={false} autoCapitalize="none"
                  onChange={(event) => onChange({ ...images, [model]: event.currentTarget.value })} />
              </Field>
            </div>
          );
        })}
        <Toggle label="Crear con la nube sin preguntar" checked={images.cloud_without_asking}
          hint="Para enviar una foto tuya pregunta siempre. Si el agente ha leído contenido externo o datos privados, te pedirá permiso igualmente."
          onChange={(cloud_without_asking) => onChange({ ...images, cloud_without_asking })} />
      </div>
    </Section>
  );
}

import { useEffect, useState } from "react";
import { api } from "../lib/api";
import { savesPhotos, setSavesPhotos } from "../lib/photos";
import type { DeviceImages as Images } from "../lib/protocol";
import { useStore } from "../store";
import { InlineConfirmation } from "./SettingsFields";
import { Button, Section, Toggle } from "./ui";

const gigabytes = (bytes: number) => `${(bytes / 1e9).toFixed(1).replace(".", ",")} GB`;

/** El modelo que crea imágenes dentro del iPhone o el iPad. */
export function DeviceImages({ images, device }: { images: Images; device: string }) {
  const progress = useStore((state) => state.brain.downloads["device-images"]);
  const answering = useStore((state) => state.brain.activeRuns.some((id) => id.startsWith("device-")));
  const attempt = useStore((state) => state.attempt);
  const refreshDevice = useStore((state) => state.refreshDevice);
  const [photos, setPhotos] = useState(savesPhotos);
  const done = progress?.done;
  const { installed, downloading } = images;
  const received = downloading && progress && !done ? progress.received : images.saved_bytes;

  useEffect(() => {
    if (done) void attempt(refreshDevice);
  }, [done, attempt, refreshDevice]);

  const act = (action: () => Promise<void>) => async () => {
    const worked = await attempt(async () => {
      await action();
      return true;
    });
    await attempt(refreshDevice);
    return worked === true;
  };

  return (
    <Section
      title={`Crear imágenes en este ${device}`}
      hint={`Pide una imagen en el chat y se crea dentro del ${device}, gratis, sin internet y sin tu ordenador. Usa Bonsai Image 4B, una versión reducida del modelo que Nova usa en el ordenador: falla más con textos y detalles pequeños.`}
    >
      {downloading ? (
        <div className="space-y-2">
          <progress aria-label="Descarga del modelo de imágenes" className="block h-2 w-full accent-accent"
            max={images.size_bytes} value={received} />
          <p className="text-sm text-soft">
            {gigabytes(received)} de {gigabytes(images.size_bytes)}. Deja Nova abierta: si sales, la descarga se para y luego
            sigue donde estaba.
          </p>
          <Button onClick={act(api.deviceImagesPause)}>Pausar</Button>
        </div>
      ) : (
        <div className="flex flex-wrap items-center gap-2">
          {installed ? (
            <span className="text-sm text-soft">Listo · ocupa {gigabytes(images.size_bytes)}</span>
          ) : (
            <Button variant="primary" onClick={act(api.deviceImagesInstall)}>
              {images.saved_bytes > 0
                ? `Continuar · faltan ${gigabytes(images.size_bytes - images.saved_bytes)}`
                : `Descargar · ${gigabytes(images.size_bytes)}`}
            </Button>
          )}
          {images.saved_bytes > 0 && (
            <InlineConfirmation label="Borrar" question={`¿Borro el modelo de imágenes de este ${device}? Tus imágenes se quedan.`}
              confirmLabel="Borrar" disabled={answering} onConfirm={act(api.deviceImagesDelete)} />
          )}
        </div>
      )}
      {!downloading && !installed && <p className="text-sm text-soft">Mejor con wifi: son {gigabytes(images.size_bytes)}.</p>}
      {done && progress.error && <p role="alert" className="text-sm break-all text-bad">{progress.error}</p>}
      {images.warning && <p className="text-sm text-warn">{images.warning}</p>}
      <Toggle label="Guardar en Fotos" checked={photos}
        hint={`Las imágenes que pidas desde este ${device} se añaden a su app Fotos. Nova no puede ver las demás.`}
        onChange={(on) => { setSavesPhotos(on); setPhotos(on); }} />
      <p className="text-sm text-soft">
        Mientras crea una imagen, deja Nova abierta: si sales, se para. Gasta batería y el {device} puede calentarse. Tu modelo de
        texto sale de la memoria, así que la respuesta siguiente tardará algo más.
      </p>
    </Section>
  );
}

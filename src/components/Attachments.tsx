import { FileText, X } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { api } from "../lib/api";
import { sizeText } from "../lib/attachments";
import type { MessageImage } from "../lib/protocol";
import { IconButton } from "./ui";

/** Últimas imágenes vistas, para no volver a pedirlas al cambiar de conversación. */
const cache = new Map<string, Promise<string>>();
const MAX_CACHED = 40;

function load(id: string): Promise<string> {
  const known = cache.get(id);
  if (known) return known;
  const image = api.image(id).then(({ jpeg_base64 }) => `data:image/jpeg;base64,${jpeg_base64}`);
  cache.set(id, image);
  image.catch(() => cache.delete(id));
  const oldest = cache.keys().next().value;
  if (cache.size > MAX_CACHED && oldest) cache.delete(oldest);
  return image;
}

export function MessageImages({ images }: { images: MessageImage[] }) {
  const [open, setOpen] = useState<string | null>(null);
  return (
    <>
      <div className="flex flex-wrap justify-end gap-2">
        {images.map((image) => (
          <Thumbnail key={image.id} image={image} alone={images.length === 1} onOpen={setOpen} />
        ))}
      </div>
      {open && <Viewer source={open} onClose={() => setOpen(null)} />}
    </>
  );
}

function Thumbnail({ image, alone, onOpen }: { image: MessageImage; alone: boolean; onOpen: (source: string) => void }) {
  const [source, setSource] = useState<string | null>(null);
  const [failed, setFailed] = useState(false);
  const [attempt, setAttempt] = useState(0);

  useEffect(() => {
    let current = true;
    setFailed(false);
    load(image.id).then(
      (data) => current && setSource(data),
      () => current && setFailed(true),
    );
    return () => {
      current = false;
    };
  }, [image.id, attempt]);

  // El hueco se reserva con su forma: el chat no salta cuando llega la imagen.
  const scale = Math.min(320 / image.width, 320 / image.height, 1);
  const size = alone ? { width: Math.max(image.width * scale, 48), aspectRatio: `${image.width} / ${image.height}` } : { width: 128, height: 128 };
  return (
    <button
      type="button"
      aria-label={failed ? "Volver a cargar la imagen" : "Ampliar la imagen"}
      disabled={!source && !failed}
      onClick={() => (source ? onOpen(source) : setAttempt(attempt + 1))}
      style={size}
      className="max-w-full overflow-hidden rounded-xl border border-line bg-hover text-sm text-soft"
    >
      {source ? <img src={source} alt="Imagen adjunta" className="size-full object-cover" /> : failed ? "Reintentar" : null}
    </button>
  );
}

function Viewer({ source, onClose }: { source: string; onClose: () => void }) {
  const dialog = useRef<HTMLDialogElement>(null);
  useEffect(() => dialog.current?.showModal(), []);
  return (
    <dialog
      ref={dialog}
      aria-label="Imagen ampliada"
      onClose={onClose}
      onClick={() => dialog.current?.close()}
      className="safe-top safe-bottom m-0 h-full max-h-none w-full max-w-none bg-black/85"
    >
      <div className="relative h-full p-4">
        <img src={source} alt="Imagen adjunta" className="size-full object-contain" />
        <IconButton label="Cerrar" className="absolute top-3 right-3 bg-card" onClick={() => dialog.current?.close()}>
          <X size={20} aria-hidden />
        </IconButton>
      </div>
    </dialog>
  );
}

export function FileCard({ name, size }: { name: string; size: number }) {
  return (
    <div className="flex h-14 w-56 max-w-full items-center gap-3 rounded-lg border border-line bg-card px-3">
      <FileText size={20} className="shrink-0 text-accent" aria-hidden />
      <span className="min-w-0">
        <span title={name} className="block truncate text-sm font-medium">{name}</span>
        <span className="block text-sm text-soft">{sizeText(size)}</span>
      </span>
    </div>
  );
}

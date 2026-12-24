/** Listo para enviar, en base64. Las imágenes van en JPEG reducido; los archivos, tal cual. */
export interface Attachment {
  id: string;
  kind: "image" | "file";
  name: string;
  size: number;
  base64: string;
}

/** Los mismos límites que `attachments.rs`. */
export const MAX_ATTACHMENTS = 6;
export const MAX_FILES_BYTES = 20_000_000;
const MAX_SIDE = 1568;
const MAX_PIXELS = 1_500_000;

export function targetSize(width: number, height: number): { width: number; height: number } {
  const scale = Math.min(MAX_SIDE / Math.max(width, height), Math.sqrt(MAX_PIXELS / (width * height)), 1);
  return { width: Math.max(1, Math.floor(width * scale)), height: Math.max(1, Math.floor(height * scale)) };
}

/**
 * Reduce la imagen antes de enviarla: una foto del móvil baja de varios megas a
 * unos cientos de KB. Al redibujarla se pierden también sus datos ocultos, como
 * el lugar en que se hizo.
 */
async function prepareImage(file: File): Promise<Attachment> {
  // `<img>` aplica la orientación de la foto y abre los formatos del sistema, como HEIC en Apple.
  const url = URL.createObjectURL(file);
  try {
    const image = new Image();
    image.src = url;
    await image.decode();
    // Un SVG puede no declarar tamaño.
    const { width, height } = targetSize(image.naturalWidth || 1024, image.naturalHeight || 1024);
    const canvas = document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext("2d");
    if (!context) throw new Error("Sin lienzo para preparar la imagen");
    // JPEG no tiene transparencia.
    context.fillStyle = "#fff";
    context.fillRect(0, 0, width, height);
    context.imageSmoothingQuality = "high";
    context.drawImage(image, 0, 0, width, height);
    const [header, base64] = canvas.toDataURL("image/jpeg", 0.85).split(",");
    if (header !== "data:image/jpeg;base64" || !base64) throw new Error("No se pudo convertir la imagen");
    return { id: crypto.randomUUID(), kind: "image", name: file.name, size: file.size, base64 };
  } finally {
    URL.revokeObjectURL(url);
  }
}

/** Un SVG se trata como lo que es: texto que el modelo puede leer. */
export function isImage(file: { name: string; type: string }): boolean {
  if (file.type === "image/svg+xml") return false;
  // Windows no reconoce algunos formatos de foto y deja el tipo vacío.
  return file.type.startsWith("image/") || /\.(jpe?g|png|webp|gif|bmp|heic|heif|avif)$/i.test(file.name);
}

export function prepare(file: File): Promise<Attachment> {
  if (isImage(file)) return prepareImage(file);
  return prepareFile(file);
}

export function prepareFile(file: File): Promise<Attachment> {
  return new Promise((resolve, reject) => {
    const reader = new FileReader();
    reader.onerror = () => reject(reader.error ?? new Error("No se pudo leer el archivo"));
    reader.onload = () => {
      const base64 = String(reader.result).split(",")[1] ?? "";
      if (base64) resolve({ id: crypto.randomUUID(), kind: "file", name: file.name, size: file.size, base64 });
      else reject(new Error("El archivo está vacío"));
    };
    reader.readAsDataURL(file);
  });
}

export function sizeText(bytes: number): string {
  if (bytes < 1000) return `${bytes} bytes`;
  if (bytes < 1_000_000) return `${Math.round(bytes / 1000)} KB`;
  return `${(bytes / 1_000_000).toLocaleString("es-ES", { maximumFractionDigits: 1 })} MB`;
}

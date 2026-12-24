/** Imagen lista para enviar: JPEG reducido, en base64. */
export interface Attachment {
  id: string;
  name: string;
  base64: string;
}

/** Los mismos límites que `attachments.rs`. */
export const MAX_IMAGES = 6;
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
export async function prepareImage(file: File): Promise<Attachment> {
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
    return { id: crypto.randomUUID(), name: file.name, base64 };
  } finally {
    URL.revokeObjectURL(url);
  }
}

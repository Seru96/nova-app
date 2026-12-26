import { type PointerEvent, useRef } from "react";

/** Distancia o velocidad (px/ms) con la que soltar cierra la hoja. */
const FAR = 120;
const FAST = 0.6;

/**
 * Arrastrar hacia abajo una hoja que ha subido desde el borde. El asa lleva estos
 * manejadores y `data-sheet` marca lo que se mueve. `close` puede no cerrar, si hay
 * cambios sin guardar: la hoja vuelve entonces a su sitio.
 */
export function useSheetDrag(close: () => void) {
  const drag = useRef<{ y: number; at: number; sheet: HTMLElement } | null>(null);

  const release = (event: PointerEvent, cancelled: boolean) => {
    const start = drag.current;
    if (!start) return;
    drag.current = null;
    const moved = event.clientY - start.y;
    start.sheet.style.transition = "";
    start.sheet.style.transform = "";
    if (!cancelled && (moved > FAR || (moved > 24 && moved / (event.timeStamp - start.at) > FAST))) close();
  };

  return {
    onPointerDown: (event: PointerEvent<HTMLElement>) => {
      const sheet = event.currentTarget.closest<HTMLElement>("[data-sheet]");
      // En pantallas anchas no es una hoja, y los botones siguen siendo botones.
      if (!sheet || window.matchMedia("(min-width: 1024px)").matches) return;
      if ((event.target as Element).closest("button, input, select, textarea, a, summary")) return;
      event.currentTarget.setPointerCapture(event.pointerId);
      drag.current = { y: event.clientY, at: event.timeStamp, sheet };
      sheet.style.transition = "none";
    },
    onPointerMove: (event: PointerEvent) => {
      if (drag.current) drag.current.sheet.style.transform = `translateY(${Math.max(0, event.clientY - drag.current.y)}px)`;
    },
    onPointerUp: (event: PointerEvent) => release(event, false),
    onPointerCancel: (event: PointerEvent) => release(event, true),
  };
}

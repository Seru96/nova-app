import { listen } from "@tauri-apps/api/event";

interface Mark {
  /** Punto en la rejilla 0–1000, o nada si la acción es de teclado. */
  point: [number, number] | null;
  label: string;
  dry_run: boolean;
}

declare global {
  interface Window {
    __NOVA_MARK__?: Mark;
  }
}

const ring = document.getElementById("ring")!;
const label = document.getElementById("label")!;

function draw(mark: Mark | null) {
  ring.hidden = !mark?.point;
  label.hidden = !mark;
  if (!mark) return;
  if (mark.point) {
    ring.style.left = `${mark.point[0] / 10}%`;
    ring.style.top = `${mark.point[1] / 10}%`;
    ring.classList.toggle("dry", mark.dry_run);
  }
  const hint = document.createElement("small");
  hint.textContent = mark.dry_run ? "simulación" : "Esc dos veces para parar";
  label.replaceChildren(mark.label, hint);
}

draw(window.__NOVA_MARK__ ?? null);
void listen<Mark | null>("nova-overlay", (event) => draw(event.payload));

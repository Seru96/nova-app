import { listen } from "@tauri-apps/api/event";
import { along, type Point } from "./lib/cursor";

/** Punto en la rejilla 0–1000 de la pantalla. */
type GridPoint = [number, number];

type Cue =
  | {
      kind: "move";
      from: GridPoint | null;
      /** Nada si la flecha todavía no ha salido. */
      to: GridPoint | null;
      ms: number;
      straight: boolean;
      label: string | null;
      dry_run: boolean;
    }
  | { kind: "press"; times: number }
  | { kind: "clear" };

declare global {
  interface Window {
    __NOVA_CUE__?: Cue | null;
  }
}

const cursor = document.getElementById("cursor")!;
const arrow = document.getElementById("arrow")!;
const label = document.getElementById("label")!;
// Los colores de siempre: blanca en Windows y negra en el Mac.
cursor.classList.toggle("mac", navigator.userAgent.includes("Mac"));
/** Al llegar una orden nueva, la animación anterior se queda sin turno. */
let turn = 0;

function place({ x, y }: Point) {
  cursor.style.transform = `translate(${x}px, ${y}px)`;
}

function pixels([x, y]: GridPoint): Point {
  return { x: (x / 1000) * window.innerWidth, y: (y / 1000) * window.innerHeight };
}

function move(cue: Extract<Cue, { kind: "move" }>) {
  const current = ++turn;
  cursor.hidden = !cue.to;
  cursor.classList.toggle("dry", cue.dry_run);
  label.hidden = !cue.label;
  if (cue.label) {
    const hint = document.createElement("small");
    hint.textContent = cue.dry_run ? "simulación" : "Esc dos veces para parar";
    label.replaceChildren(cue.label, hint);
  }
  if (!cue.to) return;
  const { to, ms, straight } = cue;
  const from = cue.from ?? to;
  const start = performance.now();
  const step = () => {
    if (current !== turn) return;
    const time = ms > 0 ? (performance.now() - start) / ms : 1;
    // Se mide en cada paso: la ventana puede cambiar de pantalla y de tamaño.
    place(along(pixels(from), pixels(to), time, straight));
    if (time < 1) requestAnimationFrame(step);
  };
  step();
}

function press(times: number) {
  const timing = { duration: 240, iterations: times, easing: "ease-out" };
  arrow.animate([{ transform: "scale(1)" }, { transform: "scale(0.78)", offset: 0.3 }, { transform: "scale(1)" }], timing);
  const ripple = document.createElement("i");
  cursor.prepend(ripple);
  ripple.animate(
    [{ transform: "scale(0.2)", opacity: 1 }, { transform: "scale(1)", opacity: 0 }],
    timing,
  ).onfinish = () => ripple.remove();
}

function play(cue: Cue | null | undefined) {
  if (!cue) return;
  if (cue.kind === "move") move(cue);
  else if (cue.kind === "press") press(cue.times);
  else {
    turn++;
    cursor.hidden = true;
    label.hidden = true;
  }
}

play(window.__NOVA_CUE__);
void listen<Cue>("nova-overlay", (event) => play(event.payload));

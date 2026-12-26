import logo from "../logo.json";

const SIDE = 298;
const [x, y] = logo.center.map((middle) => middle - SIDE / 2);

/** El pájaro de Nova, del color del texto. Cuanto más pequeño, más grueso debe ir el trazo. Con `drawing`, se dibuja solo. */
export function Logo({ stroke, className, drawing }: { stroke: number; className: string; drawing?: boolean }) {
  return (
    <svg viewBox={`${x} ${y} ${SIDE} ${SIDE}`} className={className} aria-hidden>
      <path
        d={logo.path}
        pathLength={1}
        className={drawing ? "drawing" : undefined}
        fill="none"
        stroke="currentColor"
        strokeWidth={stroke}
        strokeLinecap="round"
        strokeLinejoin="round"
      />
    </svg>
  );
}

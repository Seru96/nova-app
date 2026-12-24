import logo from "../logo.json";

const SIDE = 290;
const [x, y] = logo.center.map((middle) => middle - SIDE / 2);

/** El pájaro de Nova, del color del texto. Cuanto más pequeño, más grueso debe ir el trazo. */
export function Logo({ stroke, className }: { stroke: number; className: string }) {
  return (
    <svg viewBox={`${x} ${y} ${SIDE} ${SIDE}`} className={className} aria-hidden>
      <path d={logo.path} fill="none" stroke="currentColor" strokeWidth={stroke} strokeMiterlimit={10} />
    </svg>
  );
}

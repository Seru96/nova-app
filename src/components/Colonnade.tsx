import { Bird } from "./Bird";

/** Tamaño de cada par de columnas, de la más lejana a la más cercana. */
const DEPTHS = [0.29, 0.4, 0.56, 0.78, 1.1];
/** Punto de fuga: la luz del fondo. */
const EYE = 70;
const AXIS = 268;
const TOP = -232;
const BASE = 258;
const FLUTES = [-27, -17.5, -6, 6.5, 18, 27.5];
const NEAR = 2.2;
const FAR = 0.27;

/** Una columna jónica alrededor de su eje. La luz le llega por la izquierda. */
function Column() {
  return (
    <>
      <path d={`M-31 ${TOP + 40}C-34-60-38 80-38 ${BASE - 30}H38C38 80 34-60 31 ${TOP + 40}Z`} fill="var(--stone)" />
      <path d={`M4 ${TOP + 40}C5-60 6 80 6 ${BASE - 30}H38C38 80 34-60 31 ${TOP + 40}Z`} fill="var(--stone-shade)" opacity={0.55} />
      {FLUTES.map((x) => (
        <path key={x} d={`M${x} ${TOP + 54}L${x * 1.2} ${BASE - 40}`} stroke="var(--stone-shade)" strokeWidth={2.6} />
      ))}
      <path d={`M-44 ${BASE - 30}H44V${BASE - 16}H-44ZM-52 ${BASE - 16}H52V${BASE}H-52Z`} fill="var(--stone)" />
      <path d={`M-44 ${BASE - 16}H44M-52 ${BASE - 1}H52`} stroke="var(--stone-shade)" strokeWidth={3} />
      <path d={`M-54 ${TOP}H54V${TOP + 12}H-54ZM-44 ${TOP + 12}H44V${TOP + 40}H-44Z`} fill="var(--stone)" />
      {[-1, 1].map((side) => (
        <g key={side} transform={`translate(${side * 40} ${TOP + 31}) scale(${side * 1.5} 1.5)`}>
          <circle r={12} fill="var(--stone)" />
          <path d="M-14-9.5C-6-9.5 9-11 9 0A8 8 0 0 1-7 0A5.5 5.5 0 0 1 4 0A2.5 2.5 0 0 1-1 0" fill="none" stroke="var(--stone-shade)" strokeWidth={2} />
        </g>
      ))}
      <path d={`M-54 ${TOP + 12}H54`} stroke="var(--stone-shade)" strokeWidth={3} />
    </>
  );
}

/** Una franja que se aleja, entre dos puntos de la sección. */
function strip([x1, y1]: [number, number], [x2, y2]: [number, number]): string {
  return `M${x1 * FAR} ${y1 * FAR}L${x1 * NEAR} ${y1 * NEAR}L${x2 * NEAR} ${y2 * NEAR}L${x2 * FAR} ${y2 * FAR}Z`;
}

/** Una columnata que lleva hasta la luz, con el pájaro de Nova al fondo. */
export function Colonnade({ className }: { className?: string }) {
  return (
    <svg viewBox="-345 -215 690 575" className={`overflow-visible ${className ?? ""}`} aria-hidden>
      <defs>
        <clipPath id="colonnade-floor">
          <path d="M-2000-2000H2000V360H-2000Z" />
        </clipPath>
      </defs>
      <g clipPath="url(#colonnade-floor)">
        <g transform={`translate(0 ${EYE})`}>
          <path d={strip([-330, BASE], [330, BASE])} fill="var(--dome-1)" />
          <path d={strip([-105, BASE], [105, BASE])} fill="var(--dome-sun)" opacity={0.75} />
          <circle r={66} fill="var(--stone)" />
          <circle r={60} fill="var(--oculus)" />
          <Bird x={0} y={0} size={88} stroke={11} />
          {[1, -1].map((side) => (
            <g key={side} transform={`scale(${side} 1)`}>
              <path d={strip([AXIS - 50, TOP], [AXIS + 60, TOP])} fill="var(--niche)" />
              <path d={strip([AXIS - 50, TOP], [AXIS - 50, TOP - 62])} fill="var(--stone-shade)" />
              <path d={strip([AXIS - 50, TOP - 16], [AXIS - 50, TOP - 22])} fill="var(--stone)" />
              <path d={strip([AXIS - 50, TOP - 38], [AXIS - 50, TOP - 44])} fill="var(--stone)" />
            </g>
          ))}
          {DEPTHS.map((depth) =>
            [-1, 1].map((side) => (
              // El reflejo pone la luz del lado del pasillo en las dos filas.
              <g key={`${depth}${side}`} transform={`translate(${side * AXIS * depth} 0) scale(${side * depth} ${depth})`}>
                <Column />
              </g>
            )),
          )}
        </g>
      </g>
    </svg>
  );
}

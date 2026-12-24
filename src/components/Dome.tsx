import logo from "../logo.json";

/** Las medidas del Panteón: 28 casetones por anillo, cinco anillos y un óculo de 9 m en 43 m de cúpula. */
const COFFERS = 28;
const RADIUS = 500;
const OCULUS = 108;
const RINGS = [
  [176, 236],
  [246, 312],
  [322, 384],
  [393, 442],
  [449, 482],
] as const;
/** Por dónde entra el sol: el lado de la cúpula que ilumina. */
const SUN = 0.9;

const point = (radius: number, angle: number) => `${(radius * Math.cos(angle)).toFixed(1)} ${(radius * Math.sin(angle)).toFixed(1)}`;

/** Un casetón, o uno de sus escalones, entre dos radios y dos ángulos. */
function cell(inner: number, outer: number, middle: number, half: number): string {
  const [from, to] = [middle - half, middle + half];
  return `M${point(inner, from)}L${point(outer, from)}A${outer} ${outer} 0 0 1 ${point(outer, to)}L${point(inner, to)}A${inner} ${inner} 0 0 0 ${point(inner, from)}Z`;
}

const HALF = (Math.PI / COFFERS) * 0.8;
const coffers = RINGS.flatMap(([inner, outer], ring) =>
  Array.from({ length: COFFERS }, (_, index) => {
    const angle = ((index + 0.5) * 2 * Math.PI) / COFFERS;
    const depth = outer - inner;
    // La luz cae en un lado y se apaga al alejarse de él.
    const away = Math.abs(Math.atan2(Math.sin(angle - SUN), Math.cos(angle - SUN))) / 0.75;
    const lit = Math.max(0, 1 - Math.hypot(away, (ring - 2.2) / 2.4));
    return {
      key: `${ring}-${index}`,
      lit,
      // Los escalones se desplazan hacia el óculo, como se ven desde el suelo.
      steps: [
        cell(inner, outer, angle, HALF),
        cell(inner + depth * 0.1, outer - depth * 0.2, angle, HALF * 0.76),
        cell(inner + depth * 0.18, outer - depth * 0.4, angle, HALF * 0.52),
      ],
    };
  }),
);

const BIRD = 116;
const scale = BIRD / 290;

/** La cúpula del Panteón vista desde dentro, con el pájaro de Nova en el óculo. */
export function Dome({ className }: { className?: string }) {
  return (
    <svg viewBox="-330 -200 660 710" className={`overflow-visible ${className ?? ""}`} aria-hidden>
      <circle r={RADIUS} fill="var(--dome)" />
      <circle r={RADIUS - 6} fill="none" stroke="var(--dome-line)" strokeWidth={1.5} />
      {coffers.map(({ key, lit, steps }) => (
        <g key={key}>
          {steps.map((d, step) => (
            <path key={step} d={d} fill={`var(--dome-${step + 1})`} />
          ))}
          {/* El fondo recibe menos sol que el borde: así se sigue viendo el hueco. */}
          {lit > 0 && steps.map((d, step) => <path key={d} d={d} fill={step ? "var(--dome-3)" : "var(--dome-sun)"} opacity={step ? lit * 0.16 : lit} />)}
        </g>
      ))}
      <circle r={OCULUS + 22} fill="none" stroke="var(--dome-line)" strokeWidth={1.5} />
      <circle r={OCULUS + 8} fill="var(--dome-3)" />
      <circle r={OCULUS} fill="var(--oculus)" />
      <g transform={`scale(${scale}) translate(${-logo.center[0]!} ${-logo.center[1]!})`}>
        <path d={logo.path} fill="none" stroke="var(--oculus-ink)" strokeWidth={9} strokeMiterlimit={10} />
      </g>
    </svg>
  );
}

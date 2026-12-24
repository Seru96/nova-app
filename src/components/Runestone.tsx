import { Bird } from "./Bird";

/** Las 24 runas del futhark antiguo, en su orden. Cada una mide 1 de ancho y 2 de alto. */
const RUNES = [
  "M0 2V0M0 .9L.9 .2M0 1.4L.9 .7", "M0 2V0L.9 .6V2", "M0 2V0M0 .5L.7 1L0 1.5", "M0 2V0L.8 .6M0 .6L.8 1.2",
  "M0 2V0L.8 .5L0 1L.8 2", "M.7 .4L0 1L.7 1.6", "M0 .2L1 1.8M1 .2L0 1.8", "M0 2V0L.8 .5L0 1",
  "M0 0V2M.9 0V2M0 .7L.9 1.3", "M.45 0V2M0 .7L.9 1.3", "M.5 0V2", "M.6 .2L.1 .7L.6 1.2M.5 .8L1 1.3L.5 1.8",
  "M1 .5L.5 0V2L0 1.5", "M1 0L.5 .5L0 0V2L.5 1.5L1 2", "M.5 2V0M0 .1L.5 .9L1 .1", "M.8 .1L.1 .6L.8 1L.1 1.5L.8 1.9",
  "M.5 2V0M0 .5L.5 0L1 .5", "M0 0L.7 .5L0 1L.7 1.5L0 2Z", "M0 2V0L.5 .5L1 0V2", "M0 2V0L1 .9M1 2V0L0 .9",
  "M0 2V0L.8 .6", "M.5 .4L1 1L.5 1.6L0 1Z", "M0 .2V1.8L1 .2V1.8Z", "M0 2L.9 .8L.5 .2L.1 .8L1 2",
];

const RADIUS = 172;
const SIDE = 300;
const BAND = 32;
const HEIGHT = 38;
const LENGTH = 2 * SIDE + Math.PI * RADIUS;

/** Punto y giro a una distancia dada del arranque: sube por la izquierda, da la vuelta y baja. */
function along(distance: number): [number, number, number] {
  if (distance < SIDE) return [-RADIUS, SIDE - distance, -90];
  const turned = (distance - SIDE) / RADIUS;
  if (turned > Math.PI) return [RADIUS, distance - SIDE - Math.PI * RADIUS, 90];
  return [-RADIUS * Math.cos(turned), -RADIUS * Math.sin(turned), (turned * 180) / Math.PI - 90];
}

const arch = (radius: number) => `M${-radius} ${SIDE}V0A${radius} ${radius} 0 0 1 ${radius} 0V${SIDE}`;

/** Una piedra rúnica: las runas pintadas recorren la cinta y el pájaro de Nova está en el centro. */
export function Runestone({ className }: { className?: string }) {
  return (
    <svg viewBox="-330 -262 660 620" className={className} aria-hidden>
      {/* La piedra, su canto en sombra y la cara iluminada. */}
      <path d="M-222 352L-232 120L-222-40L-168-160L-74-222L42-230L150-184L216-84L236 60L230 220L240 352Z" fill="var(--dome-3)" />
      <path d="M-222 352L-232 120L-222-40L-168-160L-74-222L36-226L138-180L204-82L222 60L216 220L224 352Z" fill="var(--rock)" />
      <path d="M-222 352L-232 120L-222-40L-168-160L-74-222L36-226L-60-206L-154-146L-206-34L-216 120L-208 352Z" fill="var(--dome-sun)" opacity={0.55} />
      <path d="M-320 352H320" stroke="var(--dome-line)" strokeWidth={3} />
      <path d={arch(RADIUS)} fill="none" stroke="var(--band)" strokeWidth={BAND * 2} />
      <path d={`${arch(RADIUS + BAND)}H${RADIUS - BAND}V0A${RADIUS - BAND} ${RADIUS - BAND} 0 0 0 ${BAND - RADIUS} 0V${SIDE}Z`} fill="none" stroke="var(--accent)" strokeWidth={3} />
      {RUNES.map((d, index) => {
        const [x, y, turn] = along(((index + 0.5) * LENGTH) / RUNES.length);
        return (
          <path
            key={d}
            d={d}
            transform={`translate(${x.toFixed(1)} ${y.toFixed(1)}) rotate(${turn.toFixed(1)}) scale(${HEIGHT / 2}) translate(-.5 -1)`}
            fill="none"
            stroke="var(--accent)"
            strokeWidth={0.24}
          />
        );
      })}
      <circle cy={78} r={98} fill="var(--dome-3)" />
      <circle cy={78} r={90} fill="var(--oculus)" />
      <Bird x={0} y={78} size={122} />
    </svg>
  );
}

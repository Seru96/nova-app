import logo from "../logo.json";

/** El pájaro de Nova dentro de otro dibujo SVG, centrado en `x`, `y`. */
export function Bird({ x, y, size, stroke = 9 }: { x: number; y: number; size: number; stroke?: number }) {
  return (
    <g transform={`translate(${x} ${y}) scale(${size / 290}) translate(${-logo.center[0]!} ${-logo.center[1]!})`}>
      <path d={logo.path} fill="none" stroke="var(--oculus-ink)" strokeWidth={stroke} strokeMiterlimit={10} />
    </g>
  );
}

import logo from "../logo.json";

/** Mitad derecha de una columna jónica alrededor de su eje. La otra mitad es su reflejo. */
const HALF =
  "M0 208H24V200H0M19 200V194H0M15 194C15 140 13 100 12 58M5 190C5 140 4 100 4 62M0 34H24V41H0M0 58H12M18 41C29 42 28 58 18 57C11 56 12 47 18 48C21 49 20 53 18 52";
const COLUMNS = [80, 160, 240, 400, 480, 560];
const [x, y] = logo.center;

/** Una columnata a línea, con el pájaro de Nova en el centro. */
export function Colonnade({ className }: { className?: string }) {
  return (
    <svg
      viewBox="24 14 592 210"
      className={`text-soft ${className ?? ""}`}
      fill="none"
      stroke="currentColor"
      strokeWidth={1.5}
      strokeLinecap="round"
      strokeLinejoin="round"
      aria-hidden
    >
      <path d="M30 218H610M44 208H596M30 218V208M610 218V208M52 34H588M52 20H588M52 20V34M588 20V34" />
      {COLUMNS.map((axis) =>
        [1, -1].map((side) => <path key={`${axis}${side}`} transform={`translate(${axis} 0) scale(${side} 1)`} d={HALF} />),
      )}
      <path d={logo.path} transform={`translate(320 132) scale(0.4) translate(${-x!} ${-y!})`} strokeWidth={10} className="text-accent" />
    </svg>
  );
}

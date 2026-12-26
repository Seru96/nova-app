import type { SVGProps } from "react";

export interface IconProps extends SVGProps<SVGSVGElement> {
  size?: number;
}

/**
 * Los iconos de Nova, con el mismo dibujo que el pájaro: una línea fina de
 * puntas redondas. Rejilla de 24.
 */
function icon(d: string) {
  return function Icon({ size = 24, ...rest }: IconProps) {
    return (
      <svg
        width={size}
        height={size}
        viewBox="0 0 24 24"
        fill="none"
        stroke="currentColor"
        strokeWidth={size < 18 ? 1.8 : 1.5}
        strokeLinecap="round"
        strokeLinejoin="round"
        {...rest}
      >
        <path d={d} />
      </svg>
    );
  };
}

export const Temple = icon("M3 8.5L12 3l9 5.5zM5.5 8.5V18M10 8.5V18M14 8.5V18M18.5 8.5V18M3.5 18h17M2 21h20");

const SHEET = "M5 2.5h9l5 5v14H5z";
const RING = "M12 3a9 9 0 1 1 0 18a9 9 0 0 1 0-18z";

// Los tres lugares de Nova.
/** Una pluma: nueva conversación. */
export const Quill = icon("M3.5 21.5C6 13 11 5 20.5 2.5c.5 8-4.5 13.5-13 13.5M6 17c3-4.5 6-7.5 9.5-10");
/** Una antorcha encendida: el Centro Proactivo vigila. */
export const Torch = icon("M12 1.5c3.2 2.8 4.5 4.7 4.5 6.8a4.5 4.5 0 0 1-9 0c0-1.6.9-2.6 2-3.6c.3 1 .7 1.5 1.3 1.9c.2-1.9.3-3.3 1.2-5.1zM5.5 13h13l-2.5 3.5H8zM10 16.5l1.2 6h1.6l1.2-6");
/** Un compás de arquitecto: ajustes. */
export const Compass = icon("M12 1.5v3M12 4.5a2.3 2.3 0 1 1 0 4.6a2.3 2.3 0 0 1 0-4.6zM11 8.9L5 22M13 8.9L19 22M5.5 15.5c4 2.7 9 2.7 13 0");

// Los paneles.
export const Chats = icon("M12 4c5 0 9 3.3 9 7.5S17 19 12 19c-1 0-2-.1-2.9-.4L4.5 20.5l1-3.6C4 15.5 3 13.6 3 11.5C3 7.3 7 4 12 4z");
export const PanelLeft = icon("M3.5 5h17v14h-17zM9 5v14");
export const PanelRight = icon("M3.5 5h17v14h-17zM15 5v14");
export const Maximize = icon("M14 4h6v6M20 4l-7 7M10 20H4v-6M4 20l7-7");
export const Minimize = icon("M20 10h-6V4M14 10l7-7M4 14h6v6M10 14l-7 7");

// Acciones.
export const ArrowDown = icon("M12 3v17M5 13l7 7l7-7");
export const ArrowUp = icon("M12 21V4M5 11l7-7l7 7");
export const Check = icon("M4 12.5l5.5 6L20 5.5");
export const ChevronDown = icon("M5 9l7 7l7-7");
export const ChevronRight = icon("M9 5l7 7l-7 7");
export const ChevronUp = icon("M5 15l7-7l7 7");
export const Copy = icon("M8.5 8.5h12v12h-12zM15.5 5.5v-2h-12v12h2");
export const Download = icon("M12 3v13M6 10.5l6 6l6-6M3.5 21h17");
export const ExternalLink = icon("M11 4.5H3.5v16h16V13M14 3.5h6.5V10M20.5 3.5L11 13");
export const Link2 = icon("M9.5 7H7a5 5 0 0 0 0 10h2.5M14.5 7H17a5 5 0 0 1 0 10h-2.5M8 12h8");
export const Menu = icon("M3 6h18M3 12h18M3 18h11");
export const ScreenPointer = icon("M21 9.5v-5H3v11h6M8 20h4M12 9.5l9.5 4-4.1 1.5-1.5 4z");
export const Paperclip = icon("M20 11l-8.5 8.5a5 5 0 0 1-7-7L13 4a3.4 3.4 0 0 1 4.8 4.8L9.5 17a1.7 1.7 0 0 1-2.4-2.4L14.5 7");
export const Plus = icon("M12 4v16M4 12h16");
export const RefreshCw = icon("M20 10A8.3 8.3 0 0 0 5 7.5L3.5 10M3.5 4v6h6M4 14a8.3 8.3 0 0 0 15 2.5l1.5-2.5M20.5 20v-6h-6");
export const RotateCw = icon("M20.5 12a8.5 8.5 0 1 1-2.5-6l2.5 2.5M20.5 2.5v6h-6");
export const Save = icon("M3.5 3.5h13l4 4v13h-17zM7.5 3.5v5h8v-5M7 20.5v-7h10v7");
export const Search = icon("M10.5 3.5a7 7 0 1 1 0 14a7 7 0 0 1 0-14zM15.5 15.5l6 6");
export const Send = icon("M2.5 11L21.5 2.5L15 21.5l-4-8.5zM11 13L21.5 2.5");
export const Square = icon("M5 5h14v14H5z");
export const Trash2 = icon("M3.5 6h17M9 6V3h6v3M5.5 6L7 21h10l1.5-15M10 10l.5 7M14 10l-.5 7");
export const X = icon("M5 5l14 14M19 5L5 19");

// Estados y objetos.
export const CircleHelp = icon(`${RING}M9 9.5a3 3 0 1 1 4.5 2.6C12.4 12.7 12 13.3 12 14.5M12 16.3v1.7`);
export const CircleSlash = icon(`${RING}M5.6 5.6l12.8 12.8`);
export const OctagonX = icon("M8 2.5h8L21.5 8v8L16 21.5H8L2.5 16V8zM9 9l6 6M15 9l-6 6");
export const Eye = icon("M1.5 12C5 6.5 8.5 4.5 12 4.5S19 6.5 22.5 12C19 17.5 15.5 19.5 12 19.5S5 17.5 1.5 12zM12 8.8a3.2 3.2 0 1 1 0 6.4a3.2 3.2 0 0 1 0-6.4z");
export const EyeOff = icon("M1.5 9.5C5 14 8.5 16 12 16s7-2 10.5-6.5M12 16v4M6 14.5L4 18M18 14.5l2 3.5");
export const Sun = icon("M12 7.5a4.5 4.5 0 1 1 0 9a4.5 4.5 0 0 1 0-9zM12 1.5V5M12 19v3.5M1.5 12H5M19 12h3.5M4.5 4.5L7 7M17 17l2.5 2.5M4.5 19.5L7 17M17 7l2.5-2.5");
export const Moon = icon("M14 2.5A9.7 9.7 0 1 0 21.5 15C14 16.5 9.5 9.5 14 2.5z");
export const Monitor = icon("M2.5 4h19v12.5h-19zM12 16.5v4M7 20.5h10");
export const Smartphone = icon("M6.5 2h11v20h-11zM10.5 18.5h3");
export const Cpu = icon("M6 6h12v12H6zM9.5 9.5h5v5h-5zM9 6V2.5M15 6V2.5M9 21.5V18M15 21.5V18M6 9H2.5M6 15H2.5M21.5 9H18M21.5 15H18");
export const Globe = icon(`${RING}M12 3c-5 5.5-5 12.5 0 18c5-5.5 5-12.5 0-18zM3 12h18`);
export const KeyRound = icon("M7.5 12a4.5 4.5 0 1 1 0 9a4.5 4.5 0 0 1 0-9zM10.7 13.3L21 3M15.5 8.5l3.5 3.5M18.5 5.5l2.5 2.5");
export const Folder = icon("M2.5 4.5h7l2.5 3h9.5v12.5h-19z");
export const Workflow = icon("M8.5 2.5h7v6h-7zM2.5 15.5h7v6h-7zM14.5 15.5h7v6h-7zM12 8.5V12M6 15.5V12h12v3.5");
export const Image = icon("M3 3.5h18v17H3zM3 17l5.5-6.5l4.5 5l2.5-2.5L21 18M15.5 6.5a1.5 1.5 0 1 1 0 3a1.5 1.5 0 0 1 0-3z");

// Documentos.
export const File = icon(`${SHEET}M14 2.5v5h5`);
export const FileText = icon(`${SHEET}M14 2.5v5h5M8.5 12h7M8.5 15h7M8.5 18h4`);
export const FileCode = icon(`${SHEET}M14 2.5v5h5M10.5 11.5L8 14.5l2.5 3M13.5 11.5l2.5 3l-2.5 3`);
export const FileSpreadsheet = icon(`${SHEET}M14 2.5v5h5M8 11.5h8v7H8zM8 15h8M12 11.5v7`);
export const Table = icon("M3 4h18v16H3zM3 9.5h18M3 14.7h18M12 9.5V20");

// Edición de texto.
export const AlignLeft = icon("M3 5h18M3 10h11M3 15h18M3 20h11");
export const AlignCenter = icon("M3 5h18M6.5 10h11M3 15h18M6.5 20h11");
export const AlignRight = icon("M3 5h18M10 10h11M3 15h18M10 20h11");
export const AlignJustify = icon("M3 5h18M3 10h18M3 15h18M3 20h18");
export const Bold = icon("M7 4h6a4 4 0 0 1 0 8H7zM7 12h7a4 4 0 0 1 0 8H7z");
export const Italic = icon("M10 4h8M6 20h8M14 4l-4 16");
export const Underline = icon("M6 3v8a6 6 0 0 0 12 0V3M4 21h16");
export const List = icon("M8.5 5.5H21M8.5 12H21M8.5 18.5H21M3 4.5h2v2H3zM3 11h2v2H3zM3 17.5h2v2H3z");
export const ListOrdered = icon("M9.5 5.5H21M9.5 12H21M9.5 18.5H21M3 4l1.5-1V9M3 15.5h3L3 20.5h3.2");
export const Undo2 = icon("M8.5 3.5l-5 5l5 5M3.5 8.5H15a5.5 5.5 0 0 1 0 11H8");
export const Redo2 = icon("M15.5 3.5l5 5l-5 5M20.5 8.5H9a5.5 5.5 0 0 0 0 11h7");

const RAYS = 8;

/** Los casetones de la cúpula, que se van encendiendo. Gira con `animate-spin`. */
export function LoaderCircle({ size = 24, ...rest }: IconProps) {
  return (
    <svg width={size} height={size} viewBox="0 0 24 24" fill="none" stroke="currentColor" strokeWidth={4} {...rest}>
      {Array.from({ length: RAYS }, (_, index) => (
        <circle
          key={index}
          cx={12}
          cy={12}
          r={8.5}
          pathLength={RAYS}
          strokeDasharray={`0.7 ${RAYS - 0.7}`}
          strokeDashoffset={-index}
          opacity={0.15 + (0.85 * index) / (RAYS - 1)}
        />
      ))}
    </svg>
  );
}

import { Download } from "lucide-react";
import { useEffect, useRef, useState } from "react";
import { cellText, columnName, type SaveOption, type SheetPage } from "../lib/documents";
import { IconButton } from "./ui";

export function SheetView({ pages, active, onSelect }: { pages: SheetPage[]; active: number; onSelect: (index: number) => void }) {
  const page = pages[active];
  if (!page) return <p className="p-5 text-sm text-soft">No hay vista previa de este libro. Guárdalo o ábrelo para verlo.</p>;
  const columns = page.rows[0]?.length ?? 0;
  const cut = page.total[0] > page.rows.length || page.total[1] > columns;
  const heading = "sticky bg-side font-normal text-soft select-none";
  return (
    <div className="flex h-full flex-col">
      <div className="min-h-0 flex-1 overflow-auto">
        {page.rows.length === 0 && <p className="p-5 text-sm text-soft">La tabla está vacía.</p>}
        {page.rows.length > 0 && (
          <table className="border-separate border-spacing-0 text-sm">
            <thead>
              <tr>
                <th className={`${heading} top-0 left-0 z-20 border-r border-b border-line`} aria-label="Fila" />
                {Array.from({ length: columns }, (_, column) => (
                  <th key={column} scope="col" className={`${heading} top-0 z-10 border-r border-b border-line px-2 py-1 text-xs`}>
                    {columnName(column)}
                  </th>
                ))}
              </tr>
            </thead>
            <tbody>
              {page.rows.map((row, index) => (
                <tr key={index}>
                  <th scope="row" className={`${heading} left-0 z-10 border-r border-b border-line px-2 text-right text-xs tabular-nums`}>
                    {index + 1}
                  </th>
                  {row.map((cell, column) => (
                    <td
                      key={column}
                      className={`max-w-80 min-w-20 border-r border-b border-line px-2 py-1 align-top break-words ${
                        typeof cell === "string" ? "" : "text-right whitespace-nowrap tabular-nums"
                      }`}
                    >
                      {cellText(cell)}
                    </td>
                  ))}
                </tr>
              ))}
            </tbody>
          </table>
        )}
      </div>
      {cut && (
        <p className="border-t border-line px-4 py-2 text-sm text-soft">
          Aquí solo se ve el principio: la tabla tiene {page.total[0].toLocaleString("es-ES")} filas y {page.total[1]} columnas.
        </p>
      )}
      {pages.length > 1 && (
        <div role="tablist" aria-label="Hojas" className="flex shrink-0 gap-1 overflow-x-auto border-t border-line px-2 py-1.5 safe-bottom">
          {pages.map(({ name }, index) => (
            <button
              key={name}
              type="button"
              role="tab"
              aria-selected={index === active}
              onClick={() => onSelect(index)}
              className={`min-h-10 shrink-0 rounded-lg px-3 text-sm ${index === active ? "bg-hover font-medium" : "text-soft hover:bg-hover"}`}
            >
              {name}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

export function SaveMenu({ options, disabled, onSave }: { options: SaveOption[]; disabled: boolean; onSave: (option: SaveOption) => void }) {
  const [open, setOpen] = useState(false);
  const box = useRef<HTMLDivElement>(null);
  useEffect(() => {
    if (!open) return;
    box.current?.querySelector<HTMLElement>("[role=menuitem]")?.focus();
    const outside = (event: PointerEvent) => {
      if (!box.current?.contains(event.target as Node)) setOpen(false);
    };
    document.addEventListener("pointerdown", outside);
    return () => document.removeEventListener("pointerdown", outside);
  }, [open]);

  const keys = (event: React.KeyboardEvent<HTMLDivElement>) => {
    if (!open) return;
    if (event.key === "Escape") {
      event.stopPropagation();
      setOpen(false);
      box.current?.querySelector("button")?.focus();
    }
    const step = { ArrowDown: 1, ArrowUp: -1 }[event.key];
    if (!step) return;
    event.preventDefault();
    const items = [...event.currentTarget.querySelectorAll<HTMLElement>("[role=menuitem]")];
    items.at((items.indexOf(document.activeElement as HTMLElement) + step) % items.length)?.focus();
  };

  return (
    <div ref={box} className="relative" onKeyDown={keys}>
      <IconButton label="Guardar archivo" aria-haspopup="menu" aria-expanded={open} disabled={disabled} onClick={() => setOpen(!open)}>
        <Download size={18} />
      </IconButton>
      {open && (
        <div role="menu" aria-label="Guardar como" className="absolute top-full right-0 z-30 mt-1 w-max rounded-xl border border-line bg-card p-1 shadow-lg">
          {options.map((option) => (
            <button
              key={option.extension}
              type="button"
              role="menuitem"
              onClick={() => {
                setOpen(false);
                onSave(option);
              }}
              className="block min-h-11 w-full rounded-lg px-3 text-left text-sm hover:bg-hover"
            >
              {option.label}
            </button>
          ))}
        </div>
      )}
    </div>
  );
}

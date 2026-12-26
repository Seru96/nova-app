import { type KeyboardEvent, useRef } from "react";
import { readableCode } from "../lib/preview";
import type { Artifact } from "../lib/protocol";
import { VersionPicker } from "./VersionPicker";

/** Escribe como si lo hiciera el usuario, para que deshacer también lo quite. */
function type(box: HTMLTextAreaElement, text: string) {
  box.focus();
  if (!document.execCommand("insertText", false, text)) {
    box.setRangeText(text, box.selectionStart, box.selectionEnd, "end");
    box.dispatchEvent(new Event("input", { bubbles: true }));
  }
}

/** Un texto, un programa o una página, tal como están escritos. */
export function TextEditor({ artifact, changed, save, prose, large }: {
  artifact: Artifact;
  changed: (value: string) => void;
  save: () => void;
  /** Se lee como texto y no como código. */
  prose: boolean;
  large: boolean;
}) {
  const box = useRef<HTMLTextAreaElement>(null);

  const keys = (event: KeyboardEvent<HTMLTextAreaElement>) => {
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "s") {
      event.preventDefault();
      save();
    } else if (event.key === "Escape") {
      // El tabulador sangra el código: así se puede salir del cuadro con el teclado.
      event.preventDefault();
      event.currentTarget.blur();
    } else if (event.key === "Tab" && !prose && !event.shiftKey && !event.nativeEvent.isComposing) {
      event.preventDefault();
      type(event.currentTarget, artifact.content.includes("\n\t") ? "\t" : "  ");
    }
  };

  return (
    <div className="flex h-full flex-col">
      <VersionPicker
        id={artifact.id}
        onPick={(version) => {
          box.current?.select();
          if (box.current) type(box.current, version.content);
        }}
      />
      <textarea
        ref={box}
        autoFocus
        aria-label={`Contenido de ${artifact.title}`}
        defaultValue={readableCode(artifact.content, artifact.language, artifact.title)}
        onChange={(event) => changed(event.target.value)}
        onKeyDown={keys}
        spellCheck={prose}
        autoCapitalize={prose ? "sentences" : "off"}
        autoCorrect={prose ? "on" : "off"}
        wrap={prose ? "soft" : "off"}
        // Por debajo de 16 px, el iPhone amplía la página al escribir.
        className={`mx-auto block min-h-0 w-full flex-1 resize-none bg-transparent px-5 py-5 text-base leading-relaxed outline-none ${
          prose ? `max-w-3xl ${large ? "lg:text-lg" : ""}` : `font-mono ${large ? "lg:text-[15px]" : "lg:text-[13px]"}`
        }`}
      />
    </div>
  );
}

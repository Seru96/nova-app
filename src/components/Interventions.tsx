import { useState } from "react";
import type { Intervention } from "../lib/protocol";
import { useStore } from "../store";
import { Button, inputClass } from "./ui";

/** El agente se ha parado y necesita una respuesta. */
export function InterventionCard({ item }: { item: Intervention }) {
  const answer = useStore((state) => state.answer);
  const [text, setText] = useState("");
  const approval = item.kind === "approval";

  return (
    <section aria-live="polite" className="space-y-3 rounded-xl border border-warn bg-card p-4">
      <h3 className="font-semibold break-words">{item.question}</h3>
      {item.detail && (
        <pre className="max-h-72 overflow-auto rounded-lg bg-side p-3 font-mono text-xs break-words whitespace-pre-wrap">{item.detail}</pre>
      )}
      {item.options.length > 0 && !approval && (
        <div className="flex flex-wrap gap-2">
          {item.options.map((option) => (
            <Button key={option} onClick={() => answer(item.id, { kind: "text", text: option })}>
              {option}
            </Button>
          ))}
        </div>
      )}
      <form
        className="space-y-3"
        onSubmit={(event) => {
          event.preventDefault();
          if (!approval && text.trim()) void answer(item.id, { kind: "text", text: text.trim() });
        }}
      >
        <input
          aria-label={approval ? "Motivo del rechazo, opcional" : "Tu respuesta"}
          placeholder={approval ? "Si lo rechazas, puedes decir por qué" : "Escribe tu respuesta"}
          value={text}
          onChange={(event) => setText(event.target.value)}
          className={inputClass}
        />
        {approval ? (
          <div className="flex gap-2">
            <Button variant="primary" onClick={() => answer(item.id, { kind: "approve" })}>Aprobar</Button>
            <Button onClick={() => answer(item.id, { kind: "reject", ...(text.trim() && { reason: text.trim() }) })}>
              Rechazar
            </Button>
          </div>
        ) : (
          <Button type="submit" variant="primary" disabled={!text.trim()}>Responder</Button>
        )}
      </form>
    </section>
  );
}

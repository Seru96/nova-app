import { useEffect, useState } from "react";
import { api } from "../lib/api";
import type { Skill } from "../lib/protocol";
import { useStore } from "../store";
import { Plus } from "./icons";
import { actionsClass, controlClass, InlineConfirmation } from "./SettingsFields";
import { Button, Field, Section } from "./ui";

const empty: Skill = { name: "", description: "", content: "", mine: true };

/** Las guías que Nova lee cuando le hacen falta: las suyas y las del usuario. */
export function SkillsSection() {
  const attempt = useStore((state) => state.attempt);
  const [skills, setSkills] = useState<Skill[]>();
  const [draft, setDraft] = useState<Skill>();
  const [isNew, setIsNew] = useState(false);
  const [busy, setBusy] = useState(false);

  useEffect(() => {
    let current = true;
    // Un ordenador con una versión anterior no tiene skills: no hay nada que enseñar.
    api.skills().then((list) => current && setSkills(list), () => {});
    return () => { current = false; };
  }, []);

  async function change(action: () => Promise<unknown>) {
    setBusy(true);
    const list = await attempt(async () => {
      await action();
      return api.skills();
    });
    setBusy(false);
    if (!list) return false;
    setSkills(list);
    setDraft(undefined);
    return true;
  }

  function edit(skill: Skill, fresh = false) {
    setDraft(skill);
    setIsNew(fresh);
  }

  if (!skills) return null;
  const taken = isNew && skills.some((skill) => skill.mine && skill.name === draft?.name);
  return (
    <Section title="Skills" hint="Guías que Nova lee solo cuando le hacen falta, para hacer algo como tú quieres.">
      <div className="min-w-0 space-y-4">
        <ul className="divide-y divide-line">
          {skills.map((skill) => (
            <li key={skill.name} className="space-y-2 py-3 first:pt-0">
              <details>
                <summary className="min-h-11 content-center text-sm">
                  {skill.name}{!skill.mine && <span className="text-soft"> · viene con Nova</span>}
                  <span className="block text-xs leading-5 text-soft">{skill.description}</span>
                </summary>
                <pre className="max-h-64 overflow-y-auto rounded-lg border border-line p-3 text-xs whitespace-pre-wrap wrap-anywhere">{skill.content}</pre>
              </details>
              <div className={actionsClass}>
                <Button variant="ghost" disabled={busy} onClick={() => edit({ ...skill, mine: true })}>
                  {skill.mine ? "Cambiar" : "Hacer la mía"}
                </Button>
                {skill.mine && (
                  <InlineConfirmation label="Borrar" question={`¿Borrar la skill «${skill.name}»?`} confirmLabel="Borrar"
                    disabled={busy} onConfirm={() => change(() => api.deleteSkill(skill.name))} />
                )}
              </div>
            </li>
          ))}
        </ul>
        {draft ? (
          <div className="space-y-4 rounded-lg border border-line p-4">
            <Field label="Nombre" hint={taken ? "Ya tienes una skill con ese nombre." : "En minúsculas, sin acentos y con guiones."}>
              <input className={controlClass} maxLength={64} value={draft.name} disabled={!isNew || busy} autoCapitalize="none"
                placeholder="mis-informes" onChange={(event) => setDraft({ ...draft, name: event.target.value.toLowerCase().replace(/\s+/g, "-") })} />
            </Field>
            <Field label="Cuándo se usa">
              <input className={controlClass} maxLength={300} value={draft.description} disabled={busy}
                placeholder="Para escribir informes de ventas" onChange={(event) => setDraft({ ...draft, description: event.target.value })} />
            </Field>
            <Field label="Instrucciones">
              <textarea className={`${controlClass} resize-y`} rows={10} maxLength={20_000} value={draft.content} disabled={busy}
                onChange={(event) => setDraft({ ...draft, content: event.target.value })} />
            </Field>
            <div className={actionsClass}>
              <Button variant="primary" onClick={() => void change(() => api.saveSkill(draft))}
                disabled={busy || taken || !draft.name || !draft.description.trim() || !draft.content.trim()}>Guardar skill</Button>
              <Button variant="ghost" disabled={busy} onClick={() => setDraft(undefined)}>Cancelar</Button>
            </div>
          </div>
        ) : (
          <Button icon={<Plus size={16} />} onClick={() => edit(empty, true)}>Nueva skill</Button>
        )}
      </div>
    </Section>
  );
}

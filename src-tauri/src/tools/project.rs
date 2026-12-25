use super::*;
use anyhow::ensure;

const PROJECT: &[Spec] = &[
    Spec {
        name: "project_note",
        usage: r#"{"text":"…"}: guarda un dato o una decisión útil para las demás conversaciones."#,
    },
    Spec {
        name: "read_chat",
        usage: r#"{"chat":"título o id"}: lee los últimos mensajes y artefactos de otra conversación del proyecto."#,
    },
    Spec {
        name: "start_chats",
        usage: r#"{"chats":[{"title":"…","goal":"…"}]}: pon de uno a cuatro trabajos independientes en cola, una sola vez. En cada goal escribe completo lo que toca a ese trabajo y nada de los otros. Di qué has repartido y que responderás aquí con el resultado cuando acaben, y termina sin esperar."#,
    },
];

impl Toolbox {
    pub(super) fn project_specs(&self, depth: u32) -> &'static [Spec] {
        if self.project.is_none() {
            &[]
        } else if depth == 0 && self.can_distribute {
            PROJECT
        } else {
            &PROJECT[..2]
        }
    }
}

impl ToolContext<'_> {
    pub(super) fn record_exposure(&self) {
        if let Err(error) = self.brain.store.expose(self.conversation_id) {
            self.cancel.cancel();
            tracing::error!(%error,"no se pudo guardar la exposición");
        }
    }

    pub(super) async fn project_tool(&self, name: &str, args: &Value) -> Result<String> {
        let id = self.toolbox.project.as_deref().context("Esta herramienta necesita un proyecto.")?;
        let db = &self.brain.store;
        match name {
            "project_note" => {
                let text = text_arg(args, "text")?;
                let marked = self.exposed() || db.exposed(self.conversation_id)?;
                self.brain.with_members(|| {
                    let project = db.add_note(id, &text, Some(marked))?;
                    self.brain.emit(ServerEvent::ProjectUpserted { project });
                    Ok(())
                })?;
                Ok("Apunte guardado.".into())
            }
            "read_chat" => {
                let query = text_arg(args, "chat")?;
                let (data, marked) = self
                    .brain
                    .with_members(|| crate::projects::read_chat(self.brain, id, self.conversation_id, &query))?;
                if marked {
                    db.expose(self.conversation_id)?;
                    self.state.inherit_exposure();
                }
                Ok(data)
            }
            "start_chats" => {
                ensure!(self.node.get().depth == 0 && self.toolbox.can_distribute, "Aquí no puedes repartir trabajos.");
                let chats = args["chats"].as_array().context("Indica los trabajos.")?;
                ensure!((1..=4).contains(&chats.len()), "Reparte entre uno y cuatro trabajos.");
                let jobs = chats
                    .iter()
                    .map(|c| Ok((text_arg(c, "title")?, text_arg(c, "goal")?)))
                    .collect::<Result<Vec<_>>>()?;
                ensure!(!self.state.distributed.swap(true, Ordering::SeqCst), "Ya has pedido repartir este objetivo.");
                let detail =
                    jobs.iter().map(|(title, goal)| format!("«{title}»\n{goal}")).collect::<Vec<_>>().join("\n\n");
                let marked = self.exposed() || db.exposed(self.conversation_id)?;
                if marked {
                    self.approve("¿Pongo estos trabajos en marcha?", &detail).await?;
                }
                let started = self.brain.distribute(self.conversation_id, &jobs, marked, self.cancel)?;
                self.state.handed_out.store(true, Ordering::SeqCst);
                let state = if started {
                    "Trabajos en cola. Di qué has repartido y termina: cuando acaben, Nova dará aquí el resultado."
                } else {
                    "Trabajos guardados, pero la cola del proyecto está en pausa. Di al usuario que pulse «Empezar» en el proyecto."
                };
                Ok(format!("{state}\n{detail}"))
            }
            _ => bail!("Herramienta desconocida."),
        }
    }
}

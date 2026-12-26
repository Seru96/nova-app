use super::*;
use crate::store::Batch;
use anyhow::ensure;
use std::collections::HashSet;

#[derive(Default)]
pub(super) struct Queue {
    /// Proyectos con la cola en marcha en esta sesión.
    active: HashSet<String>,
    /// Proyectos parados que aún tienen que cerrar algún lote.
    stopped: HashSet<String>,
}

impl Queue {
    pub(super) fn clear(&mut self) {
        self.active.clear();
        self.stopped.clear();
    }

    fn start(&mut self, id: &str) {
        self.stopped.remove(id);
        self.active.insert(id.into());
    }
}

fn capacity(local: bool) -> usize {
    if local {
        1
    } else {
        3
    }
}

fn occupied(runs: &HashMap<String, Run>) -> usize {
    runs.values().filter(|r| r.batch.is_some() && r.waiting == 0).count()
}

/// Los que ya tienen respuesta van antes que los que no han empezado.
fn claimed(runs: &HashMap<String, Run>) -> usize {
    occupied(runs) + runs.values().filter(|r| r.returning).count()
}

impl Brain {
    pub fn user_busy(&self) -> bool {
        self.runs.lock().unwrap().values().any(|r| r.batch.is_none())
    }

    /// Los que caben a la vez, según dónde estén los modelos de ese proyecto.
    fn capacity(&self, project: &str) -> usize {
        let default = || self.engines.interactive().map_or(true, |engine| engine.is_local());
        let local = |model: &Option<ProjectModel>| model.as_ref().map_or_else(default, |model| model.id.starts_with("local:"));
        capacity(self.store.project(project).map_or_else(|_| default(), |project| local(&project.agents)))
    }

    pub fn move_chat(self: &Arc<Self>, id: &str, project: Option<&str>) -> Result<Conversation> {
        let mut queue = self.queue.lock().unwrap();
        ensure!(self.active_run(id).is_none(), "Para el trabajo antes de mover la conversación.");
        if let Some(p) = project {
            self.store.project(p)?;
        }
        let c = self.store.move_chat(id, project)?;
        self.emit(ServerEvent::ConversationUpserted { conversation: c.clone() });
        self.advance(&mut queue);
        Ok(c)
    }

    pub fn delete_project(&self, id: &str, chats: bool) -> Result<()> {
        let mut queue = self.queue.lock().unwrap();
        let members = self.store.members(id)?;
        ensure!(
            members.iter().all(|c| self.active_run(&c.id).is_none()),
            "Para los trabajos antes de borrar el proyecto."
        );
        self.store.delete_project(id, chats)?;
        queue.active.remove(id);
        queue.stopped.remove(id);
        for c in members {
            self.emit(match self.store.conversation(&c.id)? {
                Some(conversation) => ServerEvent::ConversationUpserted { conversation },
                None => ServerEvent::ConversationDeleted { conversation_id: c.id },
            });
        }
        self.emit(ServerEvent::ProjectDeleted { project_id: id.into() });
        Ok(())
    }

    pub fn stop_project(self: &Arc<Self>, id: &str) -> Result<()> {
        let mut queue = self.queue.lock().unwrap();
        self.store.project(id)?;
        let members = self.store.members(id)?;
        queue.active.remove(id);
        queue.stopped.insert(id.into());
        for r in self.runs.lock().unwrap().values() {
            if members.iter().any(|c| c.id == r.conversation_id) {
                r.cancel.cancel();
            }
        }
        self.advance(&mut queue);
        Ok(())
    }

    pub fn resume_project(self: &Arc<Self>, id: &str) -> Result<()> {
        let mut queue = self.queue.lock().unwrap();
        self.store.project(id)?;
        if self.store.members(id)?.iter().any(|c| c.task == Some(Task::Queued)) {
            self.store.adopt_jobs(id)?;
            queue.start(id);
            self.advance(&mut queue);
        }
        Ok(())
    }

    /// `false` si los trabajos quedan detrás de una cola en pausa.
    pub fn distribute(
        self: &Arc<Self>,
        source: &str,
        jobs: &[(String, String)],
        marked: bool,
        cancel: &CancellationToken,
    ) -> Result<bool> {
        let mut queue = self.queue.lock().unwrap();
        ensure!(!cancel.is_cancelled(), CANCELLED);
        let c = self.store.conversation(source)?.context("No encuentro la conversación.")?;
        ensure!(c.main, "Solo se reparte desde el chat general del proyecto.");
        let id = c.project_id.context("Falta el proyecto.")?;
        let exposed = self.store.exposed(source)?;
        ensure!(marked || !exposed, "Pide permiso antes de repartir.");
        let pending = self.store.members(&id)?.iter().any(|c| c.task == Some(Task::Queued));
        let request = self.store.messages(source)?.into_iter().rfind(|m| m.role == Role::User);
        let request = request.map(|m| m.content).unwrap_or_default();
        for (conversation, message) in self.store.enqueue(&id, &request, jobs, marked || exposed)? {
            self.emit(ServerEvent::ConversationUpserted { conversation });
            self.emit(ServerEvent::MessageCompleted { message });
        }
        if !pending {
            queue.start(&id);
        }
        let started = queue.active.contains(&id);
        self.advance(&mut queue);
        Ok(started)
    }

    pub(super) fn advance(self: &Arc<Self>, queue: &mut Queue) {
        let failed = |error: anyhow::Error| {
            self.notice(NoticeLevel::Error, format!("No he podido seguir con la cola. {error}"));
            false
        };
        queue.stopped.retain(|id| self.settle(id).unwrap_or_else(failed));
        // Los resultados finales van antes que los trabajos sin empezar.
        queue.active.retain(|id| self.close_batches(id, self.capacity(id)).map(|()| true).unwrap_or_else(failed));
        queue.active.retain(|id| self.pump(id, self.capacity(id)).map(|done| !done).unwrap_or_else(failed));
    }

    /// Los lotes sin trabajos en cola ni en marcha, y si queda alguno a medias.
    fn finished_batches(&self, id: &str) -> Result<(Vec<Batch>, bool)> {
        let queued: Vec<String> =
            self.store.members(id)?.into_iter().filter(|c| c.task == Some(Task::Queued)).map(|c| c.id).collect();
        let (mut finished, mut working) = (Vec::new(), false);
        for batch in self.store.open_batches(id)? {
            let jobs = self.store.jobs(&batch.id)?;
            if jobs.iter().any(|job| queued.contains(&job.id) || self.active_run(&job.id).is_some()) {
                working = true;
            } else if jobs.is_empty() {
                self.store.end_batch(&batch.id)?;
            } else {
                finished.push(batch);
            }
        }
        Ok((finished, working))
    }

    /// Tras «Parar todo» no hace falta el modelo para contar lo que hay.
    fn settle(&self, id: &str) -> Result<bool> {
        let (finished, working) = self.finished_batches(id)?;
        for batch in finished {
            self.report(&batch.id, "Has parado los trabajos. Esto es lo que hay de cada hilo.")?;
        }
        Ok(working)
    }

    fn report(&self, batch: &str, intro: &str) -> Result<()> {
        if let Some(message) = self.store.report_batch(batch, intro)? {
            if let Some(conversation) = self.store.conversation(&message.conversation_id)? {
                self.emit(ServerEvent::ConversationUpserted { conversation });
            }
            self.emit(ServerEvent::MessageCompleted { message });
        }
        Ok(())
    }

    fn close_batches(self: &Arc<Self>, id: &str, limit: usize) -> Result<()> {
        for batch in self.finished_batches(id)?.0 {
            let mut main = self.store.main_chat(id)?;
            // Con el chat general ocupado, lo retoma `finish_run`.
            if self.active_run(&main.id).is_some() || claimed(&self.runs.lock().unwrap()) >= limit {
                break;
            }
            if self.store.claim_batch(&batch.id)? {
                main.updated_at = Utc::now();
                self.store.save_conversation(&main)?;
                self.emit(ServerEvent::ConversationUpserted { conversation: main.clone() });
                let share = Share { project: id.into(), closing: Some(batch.id) };
                self.launch(&main, batch.request, false, Some(share), super::ScreenRequest::Normal, false);
            }
        }
        Ok(())
    }

    /// Empieza los trabajos que quepan. `true` si al proyecto no le queda nada.
    fn pump(self: &Arc<Self>, id: &str, limit: usize) -> Result<bool> {
        for mut c in self.store.members(id)?.into_iter().rev().filter(|c| c.task == Some(Task::Queued)) {
            if claimed(&self.runs.lock().unwrap()) >= limit {
                return Ok(false);
            }
            self.store.claim_task(&c.id)?;
            c.task = Some(Task::Started);
            self.emit(ServerEvent::ConversationUpserted { conversation: c.clone() });
            match self.store.messages(&c.id).ok().and_then(|v| v.into_iter().next()) {
                Some(m) => {
                    let share = Share { project: id.into(), closing: None };
                    self.launch(&c, m.content, true, Some(share), super::ScreenRequest::Normal, false);
                }
                None => self.store.set_outcome(&c.id, AgentStatus::Failed)?,
            }
        }
        Ok(self.store.open_batches(id)?.is_empty())
    }

    pub(super) fn finish_run(self: &Arc<Self>, run_id: String, status: AgentStatus) {
        let mut queue = self.queue.lock().unwrap();
        let run = self.runs.lock().unwrap().remove(&run_id);
        self.emit(ServerEvent::RunFinished { run_id, status });
        if let Some(Run { batch: Some(project), closing, conversation_id, .. }) = run {
            let saved = match closing {
                Some(batch) => self.closed(&project, &batch, status),
                None => self.store.set_outcome(&conversation_id, status),
            };
            if let Err(error) = saved {
                self.notice(NoticeLevel::Error, format!("No he podido guardar el resultado. {error}"));
            }
        }
        self.advance(&mut queue);
        self.slots.notify_waiters();
    }

    fn closed(&self, project: &str, batch: &str, status: AgentStatus) -> Result<()> {
        match status {
            AgentStatus::Failed => {
                self.report(batch, "No he podido escribir el resultado final. Esto es lo que hay de cada hilo.")?;
            }
            AgentStatus::Cancelled => {
                self.report(batch, "Has parado el resultado final. Esto es lo que hay de cada hilo.")?;
            }
            _ => {
                self.store.end_batch(batch)?;
            }
        }
        let name = self.store.project(project)?.name;
        let failed = self.store.jobs(batch)?.iter().filter(|job| job.outcome.as_deref() != Some("done")).count();
        if failed == 0 {
            self.notice(NoticeLevel::Info, format!("Han terminado los trabajos de «{name}»."));
        } else {
            self.notice(NoticeLevel::Error, format!("Han terminado los trabajos de «{name}». Fallos: {failed}."));
        }
        Ok(())
    }

    pub(super) fn yield_slot(self: &Arc<Self>, run: &str) {
        let mut queue = self.queue.lock().unwrap();
        {
            let mut runs = self.runs.lock().unwrap();
            let Some(r) = runs.get_mut(run).filter(|r| r.batch.is_some()) else { return };
            r.waiting += 1;
        }
        self.advance(&mut queue);
        self.slots.notify_waiters();
    }

    pub(super) async fn reclaim_slot(&self, run: &str, cancel: &CancellationToken) {
        let project = self.runs.lock().unwrap().get(run).and_then(|run| run.batch.clone());
        let limit = project.map_or(1, |project| self.capacity(&project));
        loop {
            let available = self.slots.notified();
            {
                let _guard = self.queue.lock().unwrap();
                let mut runs = self.runs.lock().unwrap();
                let Some(r) = runs.get(run).filter(|r| r.batch.is_some()) else { return };
                if r.waiting > 1 || cancel.is_cancelled() || occupied(&runs) < limit {
                    let r = runs.get_mut(run).unwrap();
                    r.waiting -= 1;
                    r.returning = false;
                    return;
                }
                runs.get_mut(run).unwrap().returning = true;
            }
            tokio::select! { _=available=>{}, _=cancel.cancelled()=>{} }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;

    #[tokio::test]
    async fn local_and_cloud_claim_each_task_only_once() {
        for (local, limit) in [(true, 1), (false, 3)] {
            let test = TestBrain::new(&[]);
            let b = &test.brain;
            let now = Utc::now();
            let p = Project {
                id: new_id(),
                name: "Viaje".into(),
                goal: String::new(),
                instructions: String::new(),
                created_at: now,
                updated_at: now, ..Default::default()
            };
            b.store.save_project(&p, true).unwrap();
            let jobs = vec![("Tren".into(), "Busca trenes".into()); 4];
            b.store.enqueue(&p.id, "Organiza", &jobs, false).unwrap();
            let _guard = b.queue.lock().unwrap();
            for _ in 0..2 {
                assert!(!b.pump(&p.id, capacity(local)).unwrap());
            }
            assert_eq!(occupied(&b.runs.lock().unwrap()), limit);
            let members: Vec<_> = b.store.members(&p.id).unwrap().into_iter().filter(|c| !c.main).collect();
            assert_eq!(members.iter().filter(|c| c.task == Some(Task::Started)).count(), limit);
            for c in members {
                assert_eq!(b.store.messages(&c.id).unwrap().len(), 1);
                if c.task == Some(Task::Started) {
                    assert!(b.store.claim_task(&c.id).is_err());
                }
            }
            drop(_guard);
            b.cancel_all();
        }
    }

    #[tokio::test]
    async fn an_answered_job_goes_before_the_ones_not_started() {
        let test = TestBrain::new(&[]);
        let b = &test.brain;
        let now = Utc::now();
        let p = Project {
            id: new_id(),
            name: "Viaje".into(),
            goal: String::new(),
            instructions: String::new(),
            created_at: now,
            updated_at: now, ..Default::default()
        };
        b.store.save_project(&p, true).unwrap();
        b.store.enqueue(&p.id, "Organiza", &[("Tren".into(), "Busca trenes".into())], false).unwrap();
        let run = |waiting| Run {
            screen: super::super::ScreenRequest::Normal,
            simulation: false,
            batch: Some(p.id.clone()),
            waiting,
            returning: false,
            closing: None,
            conversation_id: new_id(),
            cancel: CancellationToken::new(),
        };
        // Una trabaja y la otra acaba de recibir la respuesta que esperaba.
        b.runs.lock().unwrap().extend([("a".to_string(), run(0)), ("b".to_string(), run(1))]);
        let cancel = CancellationToken::new();
        let back = b.reclaim_slot("b", &cancel);
        tokio::pin!(back);
        assert!(futures_util::poll!(back.as_mut()).is_pending());

        b.runs.lock().unwrap().remove("a");
        assert!(!b.pump(&p.id, 1).unwrap());
        assert_eq!(b.store.members(&p.id).unwrap().iter().filter(|c| c.task == Some(Task::Queued)).count(), 1);
        b.slots.notify_waiters();
        back.await;
        assert_eq!(occupied(&b.runs.lock().unwrap()), 1);
    }
}

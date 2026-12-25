use super::*;
use anyhow::ensure;

#[derive(Default)]
pub(super) struct Queue {
    // Solo los lotes activados en esta sesión.
    pub(super) batches: HashMap<String, usize>,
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

    fn capacity(&self) -> usize {
        capacity(self.engines.interactive().map_or(true, |e| e.is_local()))
    }

    pub fn move_chat(&self, id: &str, project: Option<&str>) -> Result<Conversation> {
        let _guard = self.queue.lock().unwrap();
        ensure!(self.active_run(id).is_none(), "Para el trabajo antes de mover la conversación.");
        if let Some(p) = project {
            self.store.project(p)?;
        }
        let c = self.store.move_chat(id, project)?;
        self.emit(ServerEvent::ConversationUpserted { conversation: c.clone() });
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
        queue.batches.remove(id);
        for mut c in members {
            if chats {
                self.emit(ServerEvent::ConversationDeleted { conversation_id: c.id });
            } else {
                c.project_id = None;
                self.emit(ServerEvent::ConversationUpserted { conversation: c });
            }
        }
        self.emit(ServerEvent::ProjectDeleted { project_id: id.into() });
        Ok(())
    }

    pub fn stop_project(&self, id: &str) -> Result<()> {
        let mut queue = self.queue.lock().unwrap();
        self.store.project(id)?;
        let members = self.store.members(id)?;
        queue.batches.remove(id);
        for r in self.runs.lock().unwrap().values() {
            if members.iter().any(|c| c.id == r.conversation_id) {
                r.cancel.cancel();
            }
        }
        Ok(())
    }

    pub fn resume_project(self: &Arc<Self>, id: &str) -> Result<()> {
        let mut queue = self.queue.lock().unwrap();
        self.store.project(id)?;
        if self.store.members(id)?.iter().any(|c| c.task == Some(Task::Queued)) {
            queue.batches.entry(id.into()).or_default();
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
        ensure!(c.task.is_none(), "Un trabajo repartido no puede volver a repartir.");
        let id = c.project_id.context("Falta el proyecto.")?;
        let exposed = self.store.exposed(source)?;
        ensure!(marked || !exposed, "Pide permiso antes de repartir.");
        let pending = self.store.members(&id)?.iter().any(|c| c.task == Some(Task::Queued));
        for (conversation, message) in self.store.enqueue(&id, jobs, marked || exposed)? {
            self.emit(ServerEvent::ConversationUpserted { conversation });
            self.emit(ServerEvent::MessageCompleted { message });
        }
        if !pending {
            queue.batches.entry(id.clone()).or_default();
        }
        let started = queue.batches.contains_key(&id);
        self.advance(&mut queue);
        Ok(started)
    }

    fn advance(self: &Arc<Self>, queue: &mut Queue) {
        let limit = self.capacity();
        queue.batches.retain(|id, failed| match self.pump(id, limit, failed) {
            Ok(done) => !done,
            Err(error) => {
                self.notice(NoticeLevel::Error, format!("No he podido seguir con la cola. {error}"));
                false
            }
        });
    }

    fn pump(self: &Arc<Self>, id: &str, limit: usize, failed: &mut usize) -> Result<bool> {
        for mut c in self.store.members(id)?.into_iter().rev().filter(|c| c.task == Some(Task::Queued)) {
            if claimed(&self.runs.lock().unwrap()) >= limit {
                return Ok(false);
            }
            self.store.claim_task(&c.id)?;
            c.task = Some(Task::Started);
            self.emit(ServerEvent::ConversationUpserted { conversation: c.clone() });
            match self.store.messages(&c.id).ok().and_then(|v| v.into_iter().next()) {
                Some(m) => self.launch(&c, m.content, true, Some(id.into()), super::ScreenRequest::Normal, false),
                None => *failed += 1,
            }
        }
        if self.runs.lock().unwrap().values().any(|r| r.batch.as_deref() == Some(id)) {
            return Ok(false);
        }
        let name = self.store.project(id)?.name;
        if *failed == 0 {
            self.notice(NoticeLevel::Info, format!("Han terminado los trabajos de «{name}»."));
        } else {
            self.notice(NoticeLevel::Error, format!("Han terminado los trabajos de «{name}». Fallos: {failed}."));
        }
        Ok(true)
    }

    pub(super) fn finish_run(self: &Arc<Self>, run_id: String, status: AgentStatus) {
        let mut queue = self.queue.lock().unwrap();
        let batch = self.runs.lock().unwrap().remove(&run_id).and_then(|r| r.batch);
        self.emit(ServerEvent::RunFinished { run_id, status });
        if let Some(id) = batch {
            if let Some(failed) = queue.batches.get_mut(&id) {
                *failed += usize::from(status != AgentStatus::Succeeded);
            }
            self.advance(&mut queue);
            self.slots.notify_waiters();
        }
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
        loop {
            let available = self.slots.notified();
            {
                let _guard = self.queue.lock().unwrap();
                let mut runs = self.runs.lock().unwrap();
                let Some(r) = runs.get(run).filter(|r| r.batch.is_some()) else { return };
                if r.waiting > 1 || cancel.is_cancelled() || occupied(&runs) < self.capacity() {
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
                updated_at: now,
            };
            b.store.save_project(&p, true).unwrap();
            let jobs = vec![("Tren".into(), "Busca trenes".into()); 4];
            b.store.enqueue(&p.id, &jobs, false).unwrap();
            let _guard = b.queue.lock().unwrap();
            let mut failed = 0;
            for _ in 0..2 {
                assert!(!b.pump(&p.id, capacity(local), &mut failed).unwrap());
            }
            assert_eq!(occupied(&b.runs.lock().unwrap()), limit);
            let members = b.store.members(&p.id).unwrap();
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
            updated_at: now,
        };
        b.store.save_project(&p, true).unwrap();
        b.store.enqueue(&p.id, &[("Tren".into(), "Busca trenes".into())], false).unwrap();
        let run = |waiting| Run {
            screen: super::super::ScreenRequest::Normal,
            simulation: false,
            batch: Some(p.id.clone()),
            waiting,
            returning: false,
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
        let mut failed = 0;
        assert!(!b.pump(&p.id, 1, &mut failed).unwrap());
        assert_eq!(b.store.members(&p.id).unwrap()[0].task, Some(Task::Queued));
        b.slots.notify_waiters();
        back.await;
        assert_eq!(occupied(&b.runs.lock().unwrap()), 1);
    }
}

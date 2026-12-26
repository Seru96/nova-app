use super::*;
use crate::attachments::FileAttachment;
use anyhow::ensure;

pub(super) fn migrate(db: &Connection) -> Result<()> {
    let tx = db.unchecked_transaction()?;
    tx.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS projects (
          id TEXT PRIMARY KEY, name TEXT NOT NULL, goal TEXT NOT NULL, instructions TEXT NOT NULL,
          created_at INTEGER NOT NULL, updated_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS project_notes (
          id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
          text TEXT NOT NULL, author TEXT NOT NULL CHECK(author IN ('user','nova')),
          exposed INTEGER NOT NULL CHECK(exposed IN (0,1)), created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS project_files (
          id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
          name TEXT NOT NULL, size INTEGER NOT NULL, text TEXT NOT NULL, data BLOB NOT NULL
        );
        CREATE TABLE IF NOT EXISTS project_batches (
          id TEXT PRIMARY KEY, project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
          request TEXT NOT NULL, state TEXT NOT NULL CHECK(state IN ('working','closing','closed')),
          created_at INTEGER NOT NULL
        );
        CREATE TABLE IF NOT EXISTS connector_off (
          project_id TEXT NOT NULL REFERENCES projects(id) ON DELETE CASCADE,
          connector TEXT NOT NULL, PRIMARY KEY (project_id, connector)
        ) WITHOUT ROWID;",
    )?;
    for (column, definition) in [
        ("project_id", "TEXT REFERENCES projects(id) ON DELETE SET NULL"),
        ("task", "TEXT CHECK(task IN ('queued','started'))"),
        ("exposed", "INTEGER NOT NULL DEFAULT 0 CHECK(exposed IN (0,1))"),
        ("main", "INTEGER NOT NULL DEFAULT 0 CHECK(main IN (0,1))"),
        ("batch_id", "TEXT REFERENCES project_batches(id) ON DELETE SET NULL"),
        ("outcome", "TEXT CHECK(outcome IN ('done','failed','cancelled'))"),
    ] {
        let missing: bool =
            tx.query_row("SELECT count(*)=0 FROM pragma_table_info('conversations') WHERE name=?1", [column], |r| {
                r.get(0)
            })?;
        if missing {
            tx.execute_batch(&format!("ALTER TABLE conversations ADD COLUMN {column} {definition}"))?;
            if column == "exposed" {
                // Las versiones antiguas no distinguían qué pasos leyeron datos externos.
                tx.execute_batch("UPDATE conversations SET exposed=1 WHERE id IN (
                    SELECT conversation_id FROM messages WHERE id IN (SELECT message_id FROM files UNION SELECT message_id FROM images)
                    OR json_array_length(json,'$.files')>0 OR json_array_length(json,'$.images')>0
                    UNION SELECT conversation_id FROM agent_nodes WHERE json_array_length(json,'$.steps')>0)")?;
            }
        }
    }
    for column in ["coordinator", "agents"] {
        let missing: bool =
            tx.query_row("SELECT count(*)=0 FROM pragma_table_info('projects') WHERE name=?1", [column], |r| r.get(0))?;
        if missing {
            tx.execute_batch(&format!("ALTER TABLE projects ADD COLUMN {column} TEXT"))?;
        }
    }
    tx.execute_batch(
        "CREATE INDEX IF NOT EXISTS by_project ON conversations(project_id, task);
         CREATE INDEX IF NOT EXISTS by_batch ON conversations(batch_id);
         CREATE UNIQUE INDEX IF NOT EXISTS main_chat ON conversations(project_id) WHERE main=1",
    )?;
    // Los proyectos de antes solo tenían hilos.
    let lonely: Vec<String> = tx
        .prepare("SELECT id FROM projects WHERE id NOT IN (SELECT project_id FROM conversations WHERE main=1)")?
        .query_map([], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    for id in lonely {
        add_main(&tx, &id)?;
    }
    tx.commit()?;
    Ok(())
}

fn add_main(db: &Connection, project: &str) -> Result<()> {
    db.execute(
        "INSERT INTO conversations(id,title,updated_at,project_id,main)
         SELECT ?1,'Chat general',updated_at,id,1 FROM projects WHERE id=?2",
        params![new_id(), project],
    )?;
    Ok(())
}

/// Cómo ha acabado un trabajo repartido.
pub struct Job {
    pub id: String,
    pub title: String,
    pub outcome: Option<String>,
    pub exposed: bool,
}

pub struct Batch {
    pub id: String,
    pub request: String,
}

fn date(r: &Row<'_>, i: usize) -> rusqlite::Result<DateTime<Utc>> {
    Ok(DateTime::from_timestamp_millis(r.get(i)?).unwrap_or_default())
}

fn model(r: &Row<'_>, i: usize) -> rusqlite::Result<Option<ProjectModel>> {
    Ok(r.get::<_, Option<String>>(i)?.and_then(|json| serde_json::from_str(&json).ok()))
}

fn project_row(r: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: r.get(0)?,
        name: r.get(1)?,
        goal: r.get(2)?,
        instructions: r.get(3)?,
        created_at: date(r, 4)?,
        updated_at: date(r, 5)?,
        coordinator: model(r, 6)?,
        agents: model(r, 7)?,
    })
}

fn touch(tx: &Connection, id: &str) -> Result<Project> {
    tx.execute(
        "UPDATE projects SET updated_at=max(updated_at+1,?2) WHERE id=?1",
        params![id, Utc::now().timestamp_millis()],
    )?;
    Ok(tx.query_row("SELECT id,name,goal,instructions,created_at,updated_at,coordinator,agents FROM projects WHERE id=?1", [id], project_row)?)
}

impl Store {
    pub fn projects(&self) -> Result<Vec<Project>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT id,name,goal,instructions,created_at,updated_at,coordinator,agents FROM projects ORDER BY updated_at DESC,rowid DESC")?;
        let rows = stmt.query_map([], project_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn project(&self, id: &str) -> Result<Project> {
        self.db()
            .query_row("SELECT id,name,goal,instructions,created_at,updated_at,coordinator,agents FROM projects WHERE id=?1", [id], project_row)
            .optional()?
            .context("Ese proyecto ya no existe.")
    }

    pub fn save_project(&self, p: &Project, create: bool) -> Result<Project> {
        ensure!(!p.name.trim().is_empty() && p.name.chars().count() <= 80, "Pon un nombre de hasta 80 caracteres.");
        ensure!(
            p.goal.chars().count() <= 1000 && p.instructions.chars().count() <= 4000,
            "Usa hasta 1.000 caracteres para la meta y 4.000 para las instrucciones."
        );
        let model = |chosen: &Option<ProjectModel>| chosen.as_ref().map(serde_json::to_string).transpose();
        let mut db = self.db();
        let tx = db.transaction()?;
        let sql = if create {
            "INSERT INTO projects(id,name,goal,instructions,created_at,updated_at,coordinator,agents) VALUES (?1,?2,?3,?4,?5,?5,?6,?7)"
        } else {
            "UPDATE projects SET name=?2,goal=?3,instructions=?4,updated_at=max(updated_at+1,?5),coordinator=?6,agents=?7 WHERE id=?1"
        };
        ensure!(
            tx.execute(sql, params![p.id, p.name.trim(), p.goal, p.instructions, Utc::now().timestamp_millis(), model(&p.coordinator)?, model(&p.agents)?])? == 1,
            "Ese proyecto ya no existe."
        );
        if create {
            add_main(&tx, &p.id)?;
        }
        let saved = tx.query_row("SELECT id,name,goal,instructions,created_at,updated_at,coordinator,agents FROM projects WHERE id=?1", [&p.id], project_row)?;
        tx.commit()?;
        Ok(saved)
    }

    pub fn members(&self, id: &str) -> Result<Vec<Conversation>> {
        let db = self.db();
        let mut stmt=db.prepare("SELECT id,title,updated_at,project_id,task,main FROM conversations WHERE project_id=?1 ORDER BY updated_at DESC,rowid DESC")?;
        let rows = stmt.query_map([id], Self::conversation_from)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn main_chat(&self, id: &str) -> Result<Conversation> {
        self.members(id)?.into_iter().find(|c| c.main).context("Ese proyecto ya no existe.")
    }

    pub fn last_reply(&self, id: &str) -> Result<Option<ChatMessage>> {
        self.one(
            "SELECT json FROM messages WHERE conversation_id=?1 AND json_extract(json,'$.role')='assistant'
                  ORDER BY created_at DESC,rowid DESC LIMIT 1",
            [id],
        )
    }

    pub fn recent_content(&self, id: &str) -> Result<(Vec<ChatMessage>, Vec<Artifact>)> {
        let messages = self.all(
            "SELECT json FROM messages WHERE conversation_id=?1 ORDER BY created_at DESC,rowid DESC LIMIT 8",
            [id],
        )?;
        let artifacts = self.all(
            "SELECT json FROM artifacts WHERE conversation_id=?1 ORDER BY updated_at DESC,rowid DESC LIMIT 4",
            [id],
        )?;
        Ok((messages, artifacts))
    }

    /// Los artefactos de una conversación y, en el chat general, los que ha
    /// enseñado de los hilos.
    pub fn shown_artifacts(&self, id: &str) -> Result<Vec<Artifact>> {
        self.all(
            "SELECT a.json FROM artifacts a WHERE a.conversation_id=?1 OR EXISTS(
                SELECT 1 FROM conversations m JOIN conversations c ON c.project_id=m.project_id
                WHERE m.id=?1 AND m.main=1 AND c.id=a.conversation_id AND EXISTS(
                    SELECT 1 FROM messages WHERE conversation_id=m.id AND instr(json,'[[artifact:'||a.id||']]')>0))
             ORDER BY a.updated_at,a.rowid",
            [id],
        )
    }

    pub fn move_chat(&self, id: &str, project: Option<&str>) -> Result<Conversation> {
        let db = self.db();
        let main: bool = db.query_row("SELECT main FROM conversations WHERE id=?1", [id], |r| r.get(0))?;
        ensure!(!main, "El chat general no se puede sacar de su proyecto.");
        if let Some(target) = project {
            let full: bool = db.query_row(
                "SELECT EXISTS(SELECT 1 FROM conversations WHERE id=?1 AND task='queued' AND project_id IS NOT ?2)
                 AND (SELECT count(*) FROM conversations WHERE project_id=?2 AND task='queued')>=20",
                [id, target],
                |row| row.get(0),
            )?;
            ensure!(!full, "Solo caben 20 trabajos en cola.");
        }
        db.execute(
            "UPDATE conversations SET project_id=?2,batch_id=NULL WHERE id=?1 AND project_id IS NOT ?2",
            params![id, project],
        )?;
        Ok(db.query_row(
            "SELECT id,title,updated_at,project_id,task,main FROM conversations WHERE id=?1",
            [id],
            Self::conversation_from,
        )?)
    }

    pub fn delete_project(&self, id: &str, chats: bool) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if chats {
            tx.execute("DELETE FROM conversations WHERE project_id=?1", [id])?;
        } else {
            tx.execute(
                "DELETE FROM conversations WHERE project_id=?1 AND main=1
                 AND NOT EXISTS(SELECT 1 FROM messages WHERE conversation_id=conversations.id)",
                [id],
            )?;
            tx.execute(
                "UPDATE conversations SET main=0,title=(SELECT name FROM projects WHERE id=?1) WHERE project_id=?1 AND main=1",
                [id],
            )?;
        }
        ensure!(tx.execute("DELETE FROM projects WHERE id=?1", [id])? == 1, "Ese proyecto ya no existe.");
        tx.commit()?;
        Ok(())
    }

    /// Conectores apagados en un proyecto.
    pub fn connectors_off_in(&self, project: &str) -> Result<Vec<String>> {
        let db = self.db();
        let mut query = db.prepare("SELECT connector FROM connector_off WHERE project_id=?1 ORDER BY connector")?;
        let found = query.query_map([project], |r| r.get(0))?.collect::<rusqlite::Result<_>>()?;
        Ok(found)
    }

    /// Los que no se pueden usar en una conversación, por el proyecto en el que está.
    pub fn connectors_off(&self, conversation: &str) -> Result<Vec<String>> {
        match self.conversation(conversation)?.and_then(|conversation| conversation.project_id) {
            Some(project) => self.connectors_off_in(&project),
            None => Ok(Vec::new()),
        }
    }

    pub fn set_connectors_off(&self, project: &str, off: &[String]) -> Result<()> {
        self.project(project)?;
        let db = self.db();
        let tx = db.unchecked_transaction()?;
        tx.execute("DELETE FROM connector_off WHERE project_id=?1", [project])?;
        for connector in off {
            tx.execute("INSERT OR IGNORE INTO connector_off(project_id, connector) VALUES(?1,?2)", [project, connector])?;
        }
        tx.commit()?;
        Ok(())
    }

    pub fn expose(&self, id: &str) -> Result<()> {
        ensure!(
            self.db().execute("UPDATE conversations SET exposed=1 WHERE id=?1", [id])? == 1,
            "No encuentro esa conversación."
        );
        Ok(())
    }

    pub fn exposed(&self, id: &str) -> Result<bool> {
        Ok(self.db().query_row("SELECT exposed FROM conversations WHERE id=?1", [id], |r| r.get(0))?)
    }

    pub fn notes(&self, id: &str) -> Result<Vec<ProjectNote>> {
        let db = self.db();
        let mut stmt =
            db.prepare("SELECT * FROM project_notes WHERE project_id=?1 ORDER BY created_at DESC,rowid DESC")?;
        let rows = stmt.query_map([id], |r| {
            Ok(ProjectNote {
                id: r.get(0)?,
                project_id: r.get(1)?,
                text: r.get(2)?,
                author: r.get(3)?,
                exposed: r.get(4)?,
                created_at: date(r, 5)?,
            })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn add_note(&self, id: &str, text: &str, nova: Option<bool>) -> Result<Project> {
        ensure!(
            !text.trim().is_empty() && text.chars().count() <= 1000,
            "Escribe un apunte de hasta 1.000 caracteres."
        );
        let mut db = self.db();
        let tx = db.transaction()?;
        ensure!(
            tx.execute(
                "INSERT INTO project_notes SELECT ?1,?2,?3,?4,?5,?6
            WHERE (SELECT count(*) FROM project_notes WHERE project_id=?2)<200",
                params![
                    new_id(),
                    id,
                    text,
                    if nova.is_some() { "nova" } else { "user" },
                    nova.unwrap_or_default(),
                    Utc::now().timestamp_millis()
                ]
            )? == 1,
            "Ya tienes 200 apuntes en este proyecto."
        );
        let p = touch(&tx, id)?;
        tx.commit()?;
        Ok(p)
    }

    pub fn project_files(&self, id: &str) -> Result<Vec<MessageFile>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT id,name,size FROM project_files WHERE project_id=?1 ORDER BY rowid DESC")?;
        let rows = stmt.query_map([id], |r| Ok(MessageFile { id: r.get(0)?, name: r.get(1)?, size: r.get::<_, i64>(2)? as u64 }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn project_text(&self, id: &str, file: &str) -> Result<Option<String>> {
        Ok(self
            .db()
            .query_row("SELECT text FROM project_files WHERE project_id=?1 AND id=?2", [id, file], |r| r.get(0))
            .optional()?)
    }

    pub fn project_data(&self, id: &str, file: &str) -> Result<Option<Vec<u8>>> {
        Ok(self
            .db()
            .query_row("SELECT data FROM project_files WHERE project_id=?1 AND id=?2", [id, file], |r| r.get(0))
            .optional()?)
    }

    pub fn add_project_file(&self, id: &str, f: &FileAttachment) -> Result<Project> {
        let mut db = self.db();
        let tx = db.transaction()?;
        ensure!(
            tx.execute(
                "INSERT INTO project_files SELECT ?1,?2,?3,?4,?5,?6
            WHERE (SELECT count(*)<20 AND coalesce(sum(size),0)+?4<=50000000 FROM project_files WHERE project_id=?2)",
                params![f.info.id, id, f.info.name, f.data.len() as i64, f.text, f.data]
            )? == 1,
            "Puedes guardar hasta 20 archivos y 50 MB por proyecto."
        );
        let p = touch(&tx, id)?;
        tx.commit()?;
        Ok(p)
    }

    pub fn remove_item(&self, id: &str, item: &str, file: bool) -> Result<Project> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let table = if file { "project_files" } else { "project_notes" };
        ensure!(
            tx.execute(&format!("DELETE FROM {table} WHERE project_id=?1 AND id=?2"), [id, item])? == 1,
            "No encuentro ese elemento."
        );
        let p = touch(&tx, id)?;
        tx.commit()?;
        Ok(p)
    }

    pub fn enqueue(
        &self,
        id: &str,
        request: &str,
        jobs: &[(String, String)],
        exposed: bool,
    ) -> Result<Vec<(Conversation, ChatMessage)>> {
        ensure!((1..=4).contains(&jobs.len()), "Reparte entre uno y cuatro trabajos.");
        let mut db = self.db();
        let tx = db.transaction()?;
        let count: i64 =
            tx.query_row("SELECT count(*) FROM conversations WHERE project_id=?1 AND task='queued'", [id], |r| {
                r.get(0)
            })?;
        ensure!(count + jobs.len() as i64 <= 20, "Solo caben 20 trabajos en cola.");
        let batch = new_id();
        tx.execute(
            "INSERT INTO project_batches VALUES (?1,?2,?3,'working',?4)",
            params![batch, id, request, Utc::now().timestamp_millis()],
        )?;
        let mut added = Vec::new();
        for (title, goal) in jobs {
            ensure!(!title.trim().is_empty() && !goal.trim().is_empty(), "Indica título y objetivo.");
            let now = Utc::now();
            let c = Conversation {
                id: new_id(),
                project_id: Some(id.into()),
                task: Some(Task::Queued),
                main: false,
                title: title.clone(),
                updated_at: now,
            };
            let m = ChatMessage {
                id: new_id(),
                conversation_id: c.id.clone(),
                role: Role::User,
                content: goal.clone(),
                images: vec![],
                files: vec![],
                run_id: None,
                error: None,
                tokens_per_second: None,
                created_at: now,
            };
            tx.execute("INSERT INTO conversations(id,title,updated_at,project_id,task,exposed,batch_id) VALUES (?1,?2,?3,?4,'queued',?5,?6)",
                params![c.id,title,now.timestamp_millis(),id,exposed,batch])?;
            tx.execute(
                "INSERT INTO messages(id,conversation_id,created_at,json) VALUES (?1,?2,?3,?4)",
                params![m.id, c.id, now.timestamp_millis(), serde_json::to_string(&m)?],
            )?;
            added.push((c, m));
        }
        tx.commit()?;
        Ok(added)
    }

    pub fn claim_task(&self, id: &str) -> Result<()> {
        ensure!(
            self.db().execute("UPDATE conversations SET task='started' WHERE id=?1 AND task='queued'", [id])? == 1,
            "Ese trabajo ya ha empezado."
        );
        Ok(())
    }

    /// Trabajos en cola que no son de ningún lote: los de versiones sin chat
    /// general o los que se han movido desde otro proyecto.
    pub fn adopt_jobs(&self, id: &str) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        let batch = new_id();
        tx.execute(
            "INSERT INTO project_batches SELECT ?1,?2,'Avanza en la meta del proyecto.','working',?3
             WHERE EXISTS(SELECT 1 FROM conversations WHERE project_id=?2 AND task='queued' AND batch_id IS NULL)",
            params![batch, id, Utc::now().timestamp_millis()],
        )?;
        tx.execute(
            "UPDATE conversations SET batch_id=?1 WHERE project_id=?2 AND task='queued' AND batch_id IS NULL",
            params![batch, id],
        )?;
        tx.commit()?;
        Ok(())
    }

    /// Los lotes sin respuesta final, del más antiguo al más nuevo.
    pub fn open_batches(&self, id: &str) -> Result<Vec<Batch>> {
        let db = self.db();
        let mut stmt = db.prepare(
            "SELECT id,request FROM project_batches WHERE project_id=?1 AND state='working' ORDER BY created_at,rowid",
        )?;
        let rows = stmt.query_map([id], |r| Ok(Batch { id: r.get(0)?, request: r.get(1)? }))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn batch(&self, id: &str) -> Result<Batch> {
        Ok(self.db().query_row("SELECT id,request FROM project_batches WHERE id=?1", [id], |r| {
            Ok(Batch { id: r.get(0)?, request: r.get(1)? })
        })?)
    }

    pub fn jobs(&self, batch: &str) -> Result<Vec<Job>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT id,title,outcome,exposed FROM conversations WHERE batch_id=?1 ORDER BY rowid")?;
        let rows = stmt.query_map([batch], |r| {
            Ok(Job { id: r.get(0)?, title: r.get(1)?, outcome: r.get(2)?, exposed: r.get(3)? })
        })?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn set_outcome(&self, id: &str, status: AgentStatus) -> Result<()> {
        let outcome = match status {
            AgentStatus::Succeeded => "done",
            AgentStatus::Cancelled => "cancelled",
            _ => "failed",
        };
        self.db().execute("UPDATE conversations SET outcome=?2 WHERE id=?1", params![id, outcome])?;
        Ok(())
    }

    /// `false` si otro ya lo ha cogido.
    pub fn claim_batch(&self, id: &str) -> Result<bool> {
        Ok(self.db().execute("UPDATE project_batches SET state='closing' WHERE id=?1 AND state='working'", [id])? == 1)
    }

    pub fn end_batch(&self, id: &str) -> Result<bool> {
        Ok(self.db().execute("UPDATE project_batches SET state='closed' WHERE id=?1 AND state<>'closed'", [id])? == 1)
    }

    /// Cierra el lote sin modelo: cuenta en el chat general cómo ha acabado cada
    /// trabajo. `None` si ya estaba cerrado o no le queda ninguno.
    pub fn report_batch(&self, id: &str, intro: &str) -> Result<Option<ChatMessage>> {
        let jobs = self.jobs(id)?;
        let mut content = intro.to_string();
        for job in &jobs {
            let state = match job.outcome.as_deref() {
                Some("done") => "hecho",
                Some("failed") => "ha fallado",
                _ => "sin terminar",
            };
            content.push_str(&format!("\n\n**{}**: {state}.", job.title));
            let Some(reply) = self.last_reply(&job.id)? else { continue };
            let (text, marks) = split_marks(&reply.content);
            if !text.is_empty() {
                content.push_str(&format!("\n\n{}", crate::tools::clip(&text, 1200)));
            }
            if let Some(error) = reply.error {
                content.push_str(&format!("\n\n{error}"));
            }
            content.push_str(&marks);
        }
        let mut db = self.db();
        let tx = db.transaction()?;
        let main: Option<String> = tx
            .query_row(
                "SELECT c.id FROM conversations c JOIN project_batches b ON b.project_id=c.project_id WHERE b.id=?1 AND c.main=1",
                [id],
                |r| r.get(0),
            )
            .optional()?;
        let open = tx.execute("UPDATE project_batches SET state='closed' WHERE id=?1 AND state<>'closed'", [id])? == 1;
        let (Some(main), true, false) = (main, open, jobs.is_empty()) else {
            tx.commit()?;
            return Ok(None);
        };
        let message = ChatMessage {
            id: new_id(),
            conversation_id: main,
            role: Role::Assistant,
            content,
            images: vec![],
            files: vec![],
            run_id: None,
            error: None,
            tokens_per_second: None,
            created_at: Utc::now(),
        };
        let at = message.created_at.timestamp_millis();
        tx.execute(
            "INSERT INTO messages(id,conversation_id,created_at,json) VALUES (?1,?2,?3,?4)",
            params![message.id, message.conversation_id, at, serde_json::to_string(&message)?],
        )?;
        tx.execute(
            "UPDATE conversations SET updated_at=?2,exposed=max(exposed,?3) WHERE id=?1",
            params![message.conversation_id, at, jobs.iter().any(|job| job.exposed)],
        )?;
        tx.commit()?;
        Ok(Some(message))
    }

    /// Lo que estaba en marcha al cerrar Nova no sigue solo. Los lotes que ya no
    /// tienen nada pendiente se cierran sin modelo.
    pub(super) fn recover_batches(&self) -> Result<()> {
        self.db().execute(
            "UPDATE conversations SET outcome='cancelled' WHERE batch_id IS NOT NULL AND task='started' AND outcome IS NULL",
            [],
        )?;
        let stuck: Vec<String> = {
            let db = self.db();
            let mut stmt = db.prepare(
                "SELECT id FROM project_batches b WHERE state='closing' OR state='working'
                 AND NOT EXISTS(SELECT 1 FROM conversations WHERE batch_id=b.id AND task='queued')",
            )?;
            let rows = stmt.query_map([], |r| r.get(0))?;
            rows.collect::<rusqlite::Result<_>>()?
        };
        for id in stuck {
            self.report_batch(&id, "Nova se cerró antes de darte el resultado. Esto es lo que hay de cada hilo.")?;
        }
        Ok(())
    }
}

/// Separa el texto de las tarjetas de sus artefactos.
pub fn split_marks(content: &str) -> (String, String) {
    static MARK: std::sync::LazyLock<regex::Regex> =
        std::sync::LazyLock::new(|| regex::Regex::new(r"\[\[artifact:[^\]]+\]\]").unwrap());
    let marks = MARK.find_iter(content).map(|mark| format!("\n\n{}", mark.as_str())).collect();
    (MARK.replace_all(content, "").trim().to_string(), marks)
}

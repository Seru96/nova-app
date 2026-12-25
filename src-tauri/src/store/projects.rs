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
        );",
    )?;
    for (column, definition) in [
        ("project_id", "TEXT REFERENCES projects(id) ON DELETE SET NULL"),
        ("task", "TEXT CHECK(task IN ('queued','started'))"),
        ("exposed", "INTEGER NOT NULL DEFAULT 0 CHECK(exposed IN (0,1))"),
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
    tx.execute_batch("CREATE INDEX IF NOT EXISTS by_project ON conversations(project_id, task)")?;
    tx.commit()?;
    Ok(())
}

fn date(r: &Row<'_>, i: usize) -> rusqlite::Result<DateTime<Utc>> {
    Ok(DateTime::from_timestamp_millis(r.get(i)?).unwrap_or_default())
}

fn project_row(r: &Row<'_>) -> rusqlite::Result<Project> {
    Ok(Project {
        id: r.get(0)?,
        name: r.get(1)?,
        goal: r.get(2)?,
        instructions: r.get(3)?,
        created_at: date(r, 4)?,
        updated_at: date(r, 5)?,
    })
}

fn touch(tx: &Connection, id: &str) -> Result<Project> {
    tx.execute(
        "UPDATE projects SET updated_at=max(updated_at+1,?2) WHERE id=?1",
        params![id, Utc::now().timestamp_millis()],
    )?;
    Ok(tx.query_row("SELECT * FROM projects WHERE id=?1", [id], project_row)?)
}

impl Store {
    pub fn projects(&self) -> Result<Vec<Project>> {
        let db = self.db();
        let mut stmt = db.prepare("SELECT * FROM projects ORDER BY updated_at DESC,rowid DESC")?;
        let rows = stmt.query_map([], project_row)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn project(&self, id: &str) -> Result<Project> {
        self.db()
            .query_row("SELECT * FROM projects WHERE id=?1", [id], project_row)
            .optional()?
            .context("Ese proyecto ya no existe.")
    }

    pub fn save_project(&self, p: &Project, create: bool) -> Result<Project> {
        ensure!(!p.name.trim().is_empty() && p.name.chars().count() <= 80, "Pon un nombre de hasta 80 caracteres.");
        ensure!(
            p.goal.chars().count() <= 1000 && p.instructions.chars().count() <= 4000,
            "Usa hasta 1.000 caracteres para la meta y 4.000 para las instrucciones."
        );
        let db = self.db();
        let sql = if create {
            "INSERT INTO projects VALUES (?1,?2,?3,?4,?5,?5)"
        } else {
            "UPDATE projects SET name=?2,goal=?3,instructions=?4,updated_at=max(updated_at+1,?5) WHERE id=?1"
        };
        ensure!(
            db.execute(sql, params![p.id, p.name.trim(), p.goal, p.instructions, Utc::now().timestamp_millis()])? == 1,
            "Ese proyecto ya no existe."
        );
        Ok(db.query_row("SELECT * FROM projects WHERE id=?1", [&p.id], project_row)?)
    }

    pub fn members(&self, id: &str) -> Result<Vec<Conversation>> {
        let db = self.db();
        let mut stmt=db.prepare("SELECT id,title,updated_at,project_id,task FROM conversations WHERE project_id=?1 ORDER BY updated_at DESC,rowid DESC")?;
        let rows = stmt.query_map([id], Self::conversation_from)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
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

    pub fn move_chat(&self, id: &str, project: Option<&str>) -> Result<Conversation> {
        let db = self.db();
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
            "UPDATE conversations SET project_id=?2 WHERE id=?1 AND project_id IS NOT ?2",
            params![id, project],
        )?;
        Ok(db.query_row(
            "SELECT id,title,updated_at,project_id,task FROM conversations WHERE id=?1",
            [id],
            Self::conversation_from,
        )?)
    }

    pub fn delete_project(&self, id: &str, chats: bool) -> Result<()> {
        let mut db = self.db();
        let tx = db.transaction()?;
        if chats {
            tx.execute("DELETE FROM conversations WHERE project_id=?1", [id])?;
        }
        ensure!(tx.execute("DELETE FROM projects WHERE id=?1", [id])? == 1, "Ese proyecto ya no existe.");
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
        let mut added = Vec::new();
        for (title, goal) in jobs {
            ensure!(!title.trim().is_empty() && !goal.trim().is_empty(), "Indica título y objetivo.");
            let now = Utc::now();
            let c = Conversation {
                id: new_id(),
                project_id: Some(id.into()),
                task: Some(Task::Queued),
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
            tx.execute("INSERT INTO conversations(id,title,updated_at,project_id,task,exposed) VALUES (?1,?2,?3,?4,'queued',?5)",
                params![c.id,title,now.timestamp_millis(),id,exposed])?;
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
}

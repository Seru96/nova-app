//! Persistencia en SQLite: conversaciones, árbol de agentes, correo revisado,
//! alertas y memoria del usuario.

use crate::attachments::Attachments;
use crate::email::EmailMessage;
use crate::protocol::*;
use anyhow::{Context, Result};
use chrono::{DateTime, Utc};
use rusqlite::{params, Connection, OptionalExtension, Row};
use serde::{de::DeserializeOwned, Deserialize, Serialize};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, MutexGuard};

mod projects;
pub use projects::{split_marks, Batch};

const SCHEMA: &str = "
PRAGMA journal_mode = WAL;
PRAGMA foreign_keys = ON;
CREATE TABLE IF NOT EXISTS conversations (
  id TEXT PRIMARY KEY, title TEXT NOT NULL, updated_at INTEGER NOT NULL
);
CREATE TABLE IF NOT EXISTS messages (
  id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  created_at INTEGER NOT NULL, json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS messages_by_conversation ON messages(conversation_id, created_at);
CREATE TABLE IF NOT EXISTS artifacts (
  id TEXT PRIMARY KEY,
  conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  updated_at INTEGER NOT NULL, json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS images (
  id TEXT PRIMARY KEY,
  message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  jpeg BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS images_by_message ON images(message_id);
CREATE TABLE IF NOT EXISTS files (
  id TEXT PRIMARY KEY,
  message_id TEXT NOT NULL REFERENCES messages(id) ON DELETE CASCADE,
  text TEXT NOT NULL, data BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS files_by_message ON files(message_id);
CREATE TABLE IF NOT EXISTS artifact_files (
  artifact_id TEXT PRIMARY KEY REFERENCES artifacts(id) ON DELETE CASCADE,
  path TEXT NOT NULL, bytes BLOB NOT NULL
);
CREATE INDEX IF NOT EXISTS files_by_path ON artifact_files(path);
CREATE TABLE IF NOT EXISTS artifact_versions (
  artifact_id TEXT NOT NULL REFERENCES artifacts(id) ON DELETE CASCADE,
  saved_at TEXT NOT NULL, content TEXT NOT NULL, file BLOB
);
CREATE INDEX IF NOT EXISTS versions_by_artifact ON artifact_versions(artifact_id);
CREATE TABLE IF NOT EXISTS agent_nodes (
  id TEXT PRIMARY KEY, run_id TEXT NOT NULL,
  conversation_id TEXT NOT NULL REFERENCES conversations(id) ON DELETE CASCADE,
  started_at INTEGER NOT NULL, json TEXT NOT NULL
);
CREATE INDEX IF NOT EXISTS nodes_by_run ON agent_nodes(run_id);
CREATE TABLE IF NOT EXISTS accounts (
  id TEXT PRIMARY KEY, provider TEXT NOT NULL, email TEXT NOT NULL,
  cursor TEXT, last_sync INTEGER, error TEXT, UNIQUE(provider, email)
);
CREATE TABLE IF NOT EXISTS emails (
  account_id TEXT NOT NULL REFERENCES accounts(id) ON DELETE CASCADE,
  id TEXT NOT NULL, thread_id TEXT NOT NULL, received_at INTEGER NOT NULL,
  json TEXT NOT NULL, triage TEXT, attempts INTEGER NOT NULL DEFAULT 0,
  waiting_reply INTEGER NOT NULL DEFAULT 0,
  PRIMARY KEY (account_id, id)
);
CREATE INDEX IF NOT EXISTS emails_untriaged ON emails(received_at) WHERE triage IS NULL;
CREATE TABLE IF NOT EXISTS alerts (
  id TEXT PRIMARY KEY, dedup TEXT NOT NULL UNIQUE, status TEXT NOT NULL,
  created_at INTEGER NOT NULL, json TEXT NOT NULL
);
CREATE TABLE IF NOT EXISTS memories (
  id INTEGER PRIMARY KEY, text TEXT NOT NULL UNIQUE, embedding BLOB, created_at INTEGER NOT NULL
);
CREATE VIRTUAL TABLE IF NOT EXISTS memories_fts USING fts5(
  text, content='memories', content_rowid='id', tokenize='unicode61 remove_diacritics 2'
);
CREATE TRIGGER IF NOT EXISTS memories_ai AFTER INSERT ON memories BEGIN
  INSERT INTO memories_fts(rowid, text) VALUES (new.id, new.text);
END;
CREATE TRIGGER IF NOT EXISTS memories_ad AFTER DELETE ON memories BEGIN
  INSERT INTO memories_fts(memories_fts, rowid, text) VALUES ('delete', old.id, old.text);
END;
";

pub struct Store {
    connection: Mutex<Connection>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Memory {
    pub id: i64,
    pub text: String,
    pub created_at: DateTime<Utc>,
}

fn json<T: DeserializeOwned>(row: &Row<'_>, column: &str) -> rusqlite::Result<T> {
    let text: String = row.get(column)?;
    serde_json::from_str(&text).map_err(|error| {
        rusqlite::Error::FromSqlConversionFailure(0, rusqlite::types::Type::Text, Box::new(error))
    })
}

fn time(seconds: i64) -> DateTime<Utc> {
    DateTime::from_timestamp(seconds, 0).unwrap_or_default()
}

fn status_name(status: AlertStatus) -> String {
    serde_json::to_value(status).ok().and_then(|v| v.as_str().map(str::to_string)).unwrap_or_default()
}

impl Store {
    pub fn open(path: &Path) -> Result<Self> {
        let connection =
            Connection::open(path).with_context(|| format!("no se pudo abrir {}", path.display()))?;
        Self::prepare(connection)
    }

    #[cfg(test)]
    pub fn in_memory() -> Self {
        Self::prepare(Connection::open_in_memory().unwrap()).unwrap()
    }

    fn prepare(connection: Connection) -> Result<Self> {
        connection.busy_timeout(std::time::Duration::from_secs(5))?;
        connection.execute_batch(SCHEMA)?;
        projects::migrate(&connection)?;
        let store = Self { connection: Mutex::new(connection) };
        store.recover_after_restart()?;
        store.recover_batches()?;
        Ok(store)
    }

    fn db(&self) -> MutexGuard<'_, Connection> {
        self.connection.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn all<T: DeserializeOwned>(&self, sql: &str, params: impl rusqlite::Params) -> Result<Vec<T>> {
        let db = self.db();
        let mut statement = db.prepare_cached(sql)?;
        let rows = statement.query_map(params, |row| json(row, "json"))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    fn one<T: DeserializeOwned>(&self, sql: &str, params: impl rusqlite::Params) -> Result<Option<T>> {
        Ok(self.db().query_row(sql, params, |row| json(row, "json")).optional()?)
    }

    /// Lo que estaba a medias al cerrar la app no puede continuar solo.
    fn recover_after_restart(&self) -> Result<()> {
        let nodes: Vec<AgentNode> = self.all(
            "SELECT json FROM agent_nodes WHERE json_extract(json, '$.status') IN ('running', 'waiting_user')",
            [],
        )?;
        for mut node in nodes {
            node.status = AgentStatus::Cancelled;
            node.result = Some("Nova se cerró mientras trabajaba en esto.".into());
            node.finished_at = Some(Utc::now());
            self.save_node(&node)?;
        }
        let sending: Vec<ProactiveAlert> =
            self.all("SELECT json FROM alerts WHERE status = 'sending'", [])?;
        for mut alert in sending {
            alert.status = AlertStatus::Pending;
            alert.error = Some(
                "Nova se cerró durante el envío. Mira en Enviados antes de volver a intentarlo.".into(),
            );
            self.save_alert(&alert)?;
        }
        Ok(())
    }

    // ------------------------------------------------------ Conversaciones ---

    pub fn save_conversation(&self, conversation: &Conversation) -> Result<()> {
        self.db().execute(
            "INSERT INTO conversations(id, title, updated_at, project_id) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET title = ?2, updated_at = ?3",
            params![conversation.id, conversation.title, conversation.updated_at.timestamp_millis(), conversation.project_id],
        )?;
        Ok(())
    }

    fn conversation_from(row: &Row<'_>) -> rusqlite::Result<Conversation> {
        Ok(Conversation {
            project_id: row.get(3)?,
            task: match row.get::<_, Option<String>>(4)?.as_deref() {
                Some("queued") => Some(Task::Queued),
                Some("started") => Some(Task::Started),
                _ => None,
            },
            main: row.get(5)?,
            id: row.get(0)?,
            title: row.get(1)?,
            updated_at: DateTime::from_timestamp_millis(row.get(2)?).unwrap_or_default(),
        })
    }

    pub fn conversation(&self, id: &str) -> Result<Option<Conversation>> {
        Ok(self
            .db()
            .query_row(
                "SELECT id, title, updated_at, project_id, task, main FROM conversations WHERE id = ?1",
                [id],
                Self::conversation_from,
            )
            .optional()?)
    }

    pub fn conversations(&self) -> Result<Vec<Conversation>> {
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT id, title, updated_at, project_id, task, main FROM conversations
             WHERE project_id IS NOT NULL OR id IN (
                SELECT id FROM conversations WHERE project_id IS NULL ORDER BY updated_at DESC, rowid DESC LIMIT 200
             ) ORDER BY updated_at DESC, rowid DESC",
        )?;
        let rows = statement.query_map([], Self::conversation_from)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_conversation(&self, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM conversations WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn save_message(&self, message: &ChatMessage) -> Result<()> {
        if !message.images.is_empty() || !message.files.is_empty() {
            self.expose(&message.conversation_id)?;
        }
        self.db().execute(
            "INSERT INTO messages(id, conversation_id, created_at, json) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET json = ?4",
            params![
                message.id,
                message.conversation_id,
                message.created_at.timestamp_millis(),
                serde_json::to_string(message)?
            ],
        )?;
        Ok(())
    }

    /// Guarda un mensaje nuevo con sus adjuntos: o todo o nada.
    pub fn save_message_with(&self, message: &ChatMessage, attachments: &Attachments) -> Result<()> {
        let mut db = self.db();
        let transaction = db.transaction()?;
        transaction.execute(
            "INSERT INTO messages(id, conversation_id, created_at, json) VALUES (?1, ?2, ?3, ?4)",
            params![
                message.id,
                message.conversation_id,
                message.created_at.timestamp_millis(),
                serde_json::to_string(message)?
            ],
        )?;
        if !attachments.is_empty() {
            transaction.execute("UPDATE conversations SET exposed=1 WHERE id=?1", [&message.conversation_id])?;
        }
        for image in &attachments.images {
            transaction.execute(
                "INSERT INTO images(id, message_id, jpeg) VALUES (?1, ?2, ?3)",
                params![image.info.id, message.id, image.jpeg],
            )?;
        }
        for file in &attachments.files {
            transaction.execute(
                "INSERT INTO files(id, message_id, text, data) VALUES (?1, ?2, ?3, ?4)",
                params![file.info.id, message.id, file.text, file.data],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    /// JPEG de una imagen adjunta.
    pub fn image(&self, id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.db().query_row("SELECT jpeg FROM images WHERE id = ?1", [id], |row| row.get(0)).optional()?)
    }

    /// Texto extraído de un archivo adjunto.
    pub fn file_text(&self, id: &str) -> Result<Option<String>> {
        Ok(self.db().query_row("SELECT text FROM files WHERE id = ?1", [id], |row| row.get(0)).optional()?)
    }

    /// El archivo adjunto tal como llegó.
    pub fn file_data(&self, id: &str) -> Result<Option<Vec<u8>>> {
        Ok(self.db().query_row("SELECT data FROM files WHERE id = ?1", [id], |row| row.get(0)).optional()?)
    }

    pub fn messages(&self, conversation_id: &str) -> Result<Vec<ChatMessage>> {
        self.all(
            "SELECT json FROM messages WHERE conversation_id = ?1 ORDER BY created_at, rowid",
            [conversation_id],
        )
    }

    pub fn save_artifact(&self, artifact: &Artifact) -> Result<()> {
        self.db().execute(
            "INSERT INTO artifacts(id, conversation_id, updated_at, json) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(id) DO UPDATE SET updated_at = ?3, json = ?4",
            params![
                artifact.id,
                artifact.conversation_id,
                artifact.updated_at.timestamp_millis(),
                serde_json::to_string(artifact)?
            ],
        )?;
        Ok(())
    }

    /// Guarda aparte el texto que está a punto de cambiar. De los documentos se
    /// guarda el archivo entero, con `keep_file`.
    pub fn keep_version(&self, artifact: &Artifact) -> Result<()> {
        if artifact.kind.is_file() || artifact.kind == ArtifactKind::Image || artifact.content.trim().is_empty() {
            return Ok(());
        }
        self.keep(&artifact.id, artifact.updated_at, &artifact.content, None)
    }

    /// Guarda aparte el Word que está a punto de cambiar.
    pub fn keep_file(&self, artifact_id: &str, saved_at: DateTime<Utc>, bytes: &[u8]) -> Result<()> {
        self.keep(artifact_id, saved_at, "", Some(bytes))
    }

    fn keep(&self, id: &str, saved_at: DateTime<Utc>, content: &str, file: Option<&[u8]>) -> Result<()> {
        let db = self.db();
        // Guardar dos veces lo mismo no gasta otra versión.
        db.execute(
            "INSERT INTO artifact_versions(artifact_id, saved_at, content, file) SELECT ?1, ?2, ?3, ?4
             WHERE NOT EXISTS (SELECT 1 FROM artifact_versions WHERE content = ?3 AND file IS ?4 AND rowid =
               (SELECT MAX(rowid) FROM artifact_versions WHERE artifact_id = ?1))",
            params![id, saved_at.to_rfc3339(), content, file],
        )?;
        // Las 20 últimas, sin pasar de 100 MB. La última se queda siempre.
        db.execute(
            "DELETE FROM artifact_versions WHERE artifact_id = ?1 AND rowid NOT IN (
               SELECT at FROM (
                 SELECT rowid AS at, ROW_NUMBER() OVER newest AS place,
                   SUM(LENGTH(content) + COALESCE(LENGTH(file), 0)) OVER newest AS size
                 FROM artifact_versions WHERE artifact_id = ?1 WINDOW newest AS (ORDER BY rowid DESC)
               ) WHERE place = 1 OR (place <= 20 AND size <= 100000000))",
            params![id],
        )?;
        Ok(())
    }

    /// De la más reciente a la más antigua. El archivo de un Word se pide aparte.
    pub fn versions(&self, artifact_id: &str) -> Result<Vec<ArtifactVersion>> {
        self.all(
            "SELECT json_object('id', rowid, 'saved_at', saved_at, 'content', content) AS json FROM artifact_versions
             WHERE artifact_id = ?1 ORDER BY rowid DESC",
            [artifact_id],
        )
    }

    /// El texto de una versión, o su archivo si era un Word.
    pub fn version(&self, artifact_id: &str, version: i64) -> Result<Option<(String, Option<Vec<u8>>)>> {
        Ok(self
            .db()
            .query_row(
                "SELECT content, file FROM artifact_versions WHERE artifact_id = ?1 AND rowid = ?2",
                params![artifact_id, version],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?)
    }

    pub fn delete_artifact(&self, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM artifacts WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn artifacts(&self, conversation_id: &str) -> Result<Vec<Artifact>> {
        self.all(
            "SELECT json FROM artifacts WHERE conversation_id = ?1 ORDER BY updated_at, rowid",
            [conversation_id],
        )
    }

    pub fn artifact(&self, id: &str) -> Result<Option<Artifact>> {
        Ok(self.all("SELECT json FROM artifacts WHERE id = ?1", [id])?.into_iter().next())
    }

    /// El documento tal como quedó, para descargarlo aunque luego se mueva.
    pub fn save_file(&self, artifact_id: &str, path: &Path, bytes: &[u8]) -> Result<()> {
        self.db().execute(
            "INSERT INTO artifact_files(artifact_id, path, bytes) VALUES (?1, ?2, ?3)
             ON CONFLICT(artifact_id) DO UPDATE SET path = ?2, bytes = ?3",
            params![artifact_id, path.to_string_lossy(), bytes],
        )?;
        Ok(())
    }

    pub fn forget_file(&self, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM artifact_files WHERE artifact_id = ?1", [id])?;
        Ok(())
    }

    pub fn file(&self, artifact_id: &str) -> Result<Option<(PathBuf, Vec<u8>)>> {
        let found = self
            .db()
            .query_row("SELECT path, bytes FROM artifact_files WHERE artifact_id = ?1", [artifact_id], |row| {
                Ok((PathBuf::from(row.get::<_, String>(0)?), row.get(1)?))
            })
            .optional()?;
        Ok(found)
    }

    pub fn file_path(&self, artifact_id: &str) -> Result<Option<String>> {
        let found = self
            .db()
            .query_row("SELECT path FROM artifact_files WHERE artifact_id = ?1", [artifact_id], |row| row.get(0))
            .optional()?;
        Ok(found)
    }

    /// Artefacto de la conversación que enseña ese archivo.
    pub fn file_artifact(&self, conversation_id: &str, path: &Path) -> Result<Option<String>> {
        let found = self
            .db()
            .query_row(
                "SELECT artifact_id FROM artifact_files JOIN artifacts ON artifacts.id = artifact_id
                 WHERE conversation_id = ?1 AND path = ?2",
                params![conversation_id, path.to_string_lossy()],
                |row| row.get(0),
            )
            .optional()?;
        Ok(found)
    }

    /// Nova escribió ese archivo y sigue exactamente igual.
    pub fn wrote_file(&self, path: &Path, bytes: &[u8]) -> Result<bool> {
        let found = self
            .db()
            .query_row(
                "SELECT 1 FROM artifact_files WHERE path = ?1 AND bytes = ?2",
                params![path.to_string_lossy(), bytes],
                |_| Ok(()),
            )
            .optional()?;
        Ok(found.is_some())
    }

    // ------------------------------------------------------------- Agentes ---

    pub fn save_node(&self, node: &AgentNode) -> Result<()> {
        self.db().execute(
            "INSERT INTO agent_nodes(id, run_id, conversation_id, started_at, json)
             VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(id) DO UPDATE SET json = ?5",
            params![
                node.id,
                node.run_id,
                node.conversation_id,
                node.started_at.timestamp_millis(),
                serde_json::to_string(node)?
            ],
        )?;
        Ok(())
    }

    pub fn nodes_of_conversation(&self, conversation_id: &str) -> Result<Vec<AgentNode>> {
        self.all(
            "SELECT json FROM agent_nodes WHERE conversation_id = ?1 ORDER BY started_at, rowid",
            [conversation_id],
        )
    }

    /// Nodos de los últimos objetivos, del más antiguo al más reciente.
    pub fn recent_nodes(&self, runs: u32) -> Result<Vec<AgentNode>> {
        self.all(
            "SELECT json FROM agent_nodes WHERE run_id IN (
               SELECT run_id FROM agent_nodes GROUP BY run_id ORDER BY MAX(started_at) DESC LIMIT ?1
             ) ORDER BY started_at, rowid",
            [runs],
        )
    }

    // ------------------------------------------------------------- Cuentas ---

    fn account_from(row: &Row<'_>) -> rusqlite::Result<EmailAccount> {
        let provider: String = row.get(1)?;
        Ok(EmailAccount {
            id: row.get(0)?,
            provider: if provider == "gmail" { EmailProviderKind::Gmail } else { EmailProviderKind::Outlook },
            email: row.get(2)?,
            last_sync: row.get::<_, Option<i64>>(3)?.map(time),
            error: row.get(4)?,
        })
    }

    /// Alta o reconexión: una cuenta conocida conserva su identificador.
    pub fn upsert_account(&self, provider: EmailProviderKind, email: &str) -> Result<EmailAccount> {
        let db = self.db();
        db.execute(
            "INSERT INTO accounts(id, provider, email) VALUES (?1, ?2, ?3)
             ON CONFLICT(provider, email) DO UPDATE SET error = NULL",
            params![new_id(), provider.as_str(), email],
        )?;
        Ok(db.query_row(
            "SELECT id, provider, email, last_sync, error FROM accounts WHERE provider = ?1 AND email = ?2",
            params![provider.as_str(), email],
            Self::account_from,
        )?)
    }

    pub fn accounts(&self) -> Result<Vec<EmailAccount>> {
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT id, provider, email, last_sync, error FROM accounts ORDER BY provider, email",
        )?;
        let rows = statement.query_map([], Self::account_from)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_account(&self, id: &str) -> Result<()> {
        self.db().execute("DELETE FROM accounts WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn cursor(&self, account_id: &str) -> Result<Option<String>> {
        Ok(self
            .db()
            .query_row("SELECT cursor FROM accounts WHERE id = ?1", [account_id], |row| row.get(0))
            .optional()?
            .flatten())
    }

    /// Guarda los mensajes y el cursor juntos: si algo falla no se pierde correo.
    pub fn commit_sync(
        &self,
        account_id: &str,
        messages: &[EmailMessage],
        cursor: Option<&str>,
    ) -> Result<usize> {
        let mut db = self.db();
        let transaction = db.transaction()?;
        let mut added = 0;
        for message in messages {
            // Los propios solo sirven para saber que un hilo ya tiene respuesta.
            if message.from_me {
                transaction.execute(
                    "UPDATE emails SET waiting_reply = 0
                     WHERE account_id = ?1 AND thread_id = ?2 AND received_at <= ?3",
                    params![account_id, message.thread_id, message.received_at.timestamp()],
                )?;
                continue;
            }
            added += transaction.execute(
                "INSERT INTO emails(account_id, id, thread_id, received_at, json) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT DO NOTHING",
                params![
                    account_id,
                    message.id,
                    message.thread_id,
                    message.received_at.timestamp(),
                    serde_json::to_string(message)?
                ],
            )?;
        }
        transaction.execute(
            "UPDATE accounts SET cursor = COALESCE(?2, cursor), last_sync = ?3, error = NULL WHERE id = ?1",
            params![account_id, cursor, Utc::now().timestamp()],
        )?;
        transaction.commit()?;
        Ok(added)
    }

    pub fn set_account_error(&self, account_id: &str, error: &str) -> Result<()> {
        self.db()
            .execute("UPDATE accounts SET error = ?2 WHERE id = ?1", params![account_id, error])?;
        Ok(())
    }

    // -------------------------------------------------------------- Correo ---

    fn emails_where(&self, filter: &str, params: impl rusqlite::Params) -> Result<Vec<(String, EmailMessage)>> {
        let db = self.db();
        let mut statement =
            db.prepare(&format!("SELECT account_id, json FROM emails WHERE {filter}"))?;
        let rows = statement.query_map(params, |row| Ok((row.get(0)?, json(row, "json")?)))?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Pendientes de clasificar. Tras tres fallos se dejan de intentar.
    pub fn untriaged(&self, limit: u32) -> Result<Vec<(String, EmailMessage)>> {
        self.emails_where("triage IS NULL AND attempts < 3 ORDER BY received_at LIMIT ?1", [limit])
    }

    pub fn untriaged_count(&self) -> Result<u32> {
        Ok(self.db().query_row(
            "SELECT COUNT(*) FROM emails WHERE triage IS NULL AND attempts < 3",
            [],
            |row| row.get(0),
        )?)
    }

    pub fn set_triage(&self, account_id: &str, id: &str, triage: &str, waiting_reply: bool) -> Result<()> {
        self.db().execute(
            "UPDATE emails SET triage = ?3, waiting_reply = ?4 WHERE account_id = ?1 AND id = ?2",
            params![account_id, id, triage, waiting_reply],
        )?;
        Ok(())
    }

    pub fn triage_failed(&self, account_id: &str, id: &str) -> Result<()> {
        self.db().execute(
            "UPDATE emails SET attempts = attempts + 1 WHERE account_id = ?1 AND id = ?2",
            params![account_id, id],
        )?;
        Ok(())
    }

    pub fn email(&self, account_id: &str, id: &str) -> Result<Option<EmailMessage>> {
        self.one("SELECT json FROM emails WHERE account_id = ?1 AND id = ?2", [account_id, id])
    }

    /// Mensajes que esperan respuesta desde antes de `before`.
    pub fn waiting_since(&self, before: DateTime<Utc>) -> Result<Vec<(String, EmailMessage)>> {
        self.emails_where(
            "waiting_reply = 1 AND received_at <= ?1 ORDER BY received_at LIMIT 20",
            [before.timestamp()],
        )
    }

    pub fn stop_waiting(&self, account_id: &str, thread_id: &str) -> Result<()> {
        self.db().execute(
            "UPDATE emails SET waiting_reply = 0 WHERE account_id = ?1 AND thread_id = ?2",
            params![account_id, thread_id],
        )?;
        Ok(())
    }

    // ------------------------------------------------------------- Alertas ---

    /// Devuelve `false` si ya se avisó de lo mismo.
    pub fn insert_alert(&self, dedup: &str, alert: &ProactiveAlert) -> Result<bool> {
        Ok(self.db().execute(
            "INSERT INTO alerts(id, dedup, status, created_at, json) VALUES (?1, ?2, ?3, ?4, ?5)
             ON CONFLICT(dedup) DO NOTHING",
            params![
                alert.id,
                dedup,
                status_name(alert.status),
                alert.created_at.timestamp(),
                serde_json::to_string(alert)?
            ],
        )? > 0)
    }

    pub fn save_alert(&self, alert: &ProactiveAlert) -> Result<()> {
        self.db().execute(
            "UPDATE alerts SET status = ?2, json = ?3 WHERE id = ?1",
            params![alert.id, status_name(alert.status), serde_json::to_string(alert)?],
        )?;
        Ok(())
    }

    /// Pasa una alerta de pendiente a `status` de forma atómica. Si el móvil y
    /// el PC aprueban a la vez, solo uno la consigue y el correo sale una vez.
    pub fn claim_alert(&self, id: &str, status: AlertStatus) -> Result<Option<ProactiveAlert>> {
        let changed = self.db().execute(
            "UPDATE alerts SET status = ?2, json = json_set(json, '$.status', ?2)
             WHERE id = ?1 AND status = 'pending'",
            params![id, status_name(status)],
        )?;
        if changed == 0 {
            return Ok(None);
        }
        self.alert(id)
    }

    pub fn alert(&self, id: &str) -> Result<Option<ProactiveAlert>> {
        self.one("SELECT json FROM alerts WHERE id = ?1", [id])
    }

    pub fn alerts(&self) -> Result<Vec<ProactiveAlert>> {
        self.all(
            "SELECT json FROM alerts ORDER BY status = 'pending' DESC, created_at DESC LIMIT 200",
            [],
        )
    }

    // ------------------------------------------------------------- Memoria ---

    pub fn add_memory(&self, text: &str, embedding: Option<&[f32]>) -> Result<()> {
        let blob = embedding.map(|vector| {
            vector.iter().flat_map(|value| value.to_le_bytes()).collect::<Vec<u8>>()
        });
        self.db().execute(
            "INSERT INTO memories(text, embedding, created_at) VALUES (?1, ?2, ?3)
             ON CONFLICT(text) DO UPDATE SET embedding = COALESCE(?2, embedding)",
            params![text.trim(), blob, Utc::now().timestamp()],
        )?;
        Ok(())
    }

    fn memory_from(row: &Row<'_>) -> rusqlite::Result<Memory> {
        Ok(Memory { id: row.get(0)?, text: row.get(1)?, created_at: time(row.get(2)?) })
    }

    pub fn memories(&self) -> Result<Vec<Memory>> {
        let db = self.db();
        let mut statement =
            db.prepare_cached("SELECT id, text, created_at FROM memories ORDER BY id DESC LIMIT 500")?;
        let rows = statement.query_map([], Self::memory_from)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    pub fn delete_memory(&self, id: i64) -> Result<()> {
        self.db().execute("DELETE FROM memories WHERE id = ?1", [id])?;
        Ok(())
    }

    pub fn has_memories(&self) -> Result<bool> {
        Ok(self.db().query_row("SELECT EXISTS(SELECT 1 FROM memories)", [], |row| row.get(0))?)
    }

    /// Búsqueda por palabras, sin distinguir tildes ni mayúsculas.
    pub fn search_memories_text(&self, query: &str, limit: u32) -> Result<Vec<Memory>> {
        let words: Vec<String> = query
            .split(|c: char| !c.is_alphanumeric())
            .filter(|word| word.chars().count() > 2)
            .take(24)
            .map(|word| format!("\"{word}\""))
            .collect();
        if words.is_empty() {
            return Ok(Vec::new());
        }
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT m.id, m.text, m.created_at FROM memories_fts f JOIN memories m ON m.id = f.rowid
             WHERE memories_fts MATCH ?1 ORDER BY bm25(memories_fts) LIMIT ?2",
        )?;
        let rows = statement.query_map(params![words.join(" OR "), limit], Self::memory_from)?;
        Ok(rows.collect::<rusqlite::Result<_>>()?)
    }

    /// Búsqueda por significado, con los vectores normalizados del motor local.
    pub fn search_memories_vector(&self, query: &[f32], limit: usize) -> Result<Vec<Memory>> {
        let db = self.db();
        let mut statement = db.prepare_cached(
            "SELECT id, text, created_at, embedding FROM memories WHERE embedding IS NOT NULL",
        )?;
        let rows = statement
            .query_map([], |row| Ok((Self::memory_from(row)?, row.get::<_, Vec<u8>>(3)?)))?;
        let mut scored = Vec::new();
        for row in rows {
            let (memory, blob) = row?;
            // Otro modelo de embeddings produce otra dimensión: no es comparable.
            if blob.len() != query.len() * 4 {
                continue;
            }
            let score: f32 = blob
                .as_chunks::<4>()
                .0
                .iter()
                .zip(query)
                .map(|(bytes, value)| f32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]) * value)
                .sum();
            if score > 0.35 {
                scored.push((score, memory));
            }
        }
        scored.sort_by(|a, b| b.0.total_cmp(&a.0));
        Ok(scored.into_iter().take(limit).map(|(_, memory)| memory).collect())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn email(id: &str, thread: &str, from_me: bool, at: i64) -> EmailMessage {
        EmailMessage {
            id: id.into(),
            thread_id: thread.into(),
            from_me,
            received_at: time(at),
            ..EmailMessage::default()
        }
    }

    #[test]
    fn a_reply_clears_the_wait() {
        let store = Store::in_memory();
        let account = store.upsert_account(EmailProviderKind::Gmail, "yo@x.com").unwrap();
        let first = email("1", "t", false, 100);
        assert_eq!(store.commit_sync(&account.id, std::slice::from_ref(&first), Some("c1")).unwrap(), 1);
        assert_eq!(store.commit_sync(&account.id, &[first], None).unwrap(), 0);
        assert_eq!(store.cursor(&account.id).unwrap().as_deref(), Some("c1"));
        store.set_triage(&account.id, "1", "{}", true).unwrap();
        assert_eq!(store.waiting_since(time(200)).unwrap().len(), 1);
        assert!(store.waiting_since(time(50)).unwrap().is_empty());
        store.commit_sync(&account.id, &[email("2", "t", true, 150)], None).unwrap();
        assert!(store.waiting_since(time(200)).unwrap().is_empty());
    }

    #[test]
    fn an_alert_is_claimed_once() {
        let store = Store::in_memory();
        let alert = ProactiveAlert {
            id: "a".into(),
            kind: AlertKind::Critical,
            status: AlertStatus::Pending,
            title: String::new(),
            summary: String::new(),
            account_id: "x".into(),
            account_email: String::new(),
            from: String::new(),
            reply_to: String::new(),
            subject: String::new(),
            message_id: String::new(),
            thread_id: String::new(),
            draft: None,
            error: None,
            received_at: Utc::now(),
            created_at: Utc::now(),
        };
        assert!(store.insert_alert("k", &alert).unwrap());
        assert!(!store.insert_alert("k", &alert).unwrap());
        let claimed = store.claim_alert("a", AlertStatus::Sending).unwrap().unwrap();
        assert_eq!(claimed.status, AlertStatus::Sending);
        assert!(store.claim_alert("a", AlertStatus::Sending).unwrap().is_none());
        store.recover_after_restart().unwrap();
        let recovered = store.alert("a").unwrap().unwrap();
        assert_eq!(recovered.status, AlertStatus::Pending);
        assert!(recovered.error.is_some());
    }

    #[test]
    fn memories_are_found_by_word_and_by_vector() {
        let store = Store::in_memory();
        store.add_memory("Le interesan las impresoras 3D", Some(&[1.0, 0.0])).unwrap();
        store.add_memory("El cliente Pérez paga a 30 días", Some(&[0.0, 1.0])).unwrap();
        assert_eq!(store.search_memories_text("¿qué hay de PEREZ?", 5).unwrap().len(), 1);
        assert!(store.search_memories_text("\" OR *", 5).unwrap().is_empty());
        let found = store.search_memories_vector(&[0.9, 0.1], 1).unwrap();
        assert!(found[0].text.contains("impresoras"));
        store.delete_memory(found[0].id).unwrap();
        assert!(store.search_memories_text("impresoras", 5).unwrap().is_empty());
    }
}

//! Conversación directa con el modelo, con artefactos en vivo.

use crate::brain::Brain;
use crate::model_engine::{EngineMessage, GenerateRequest, OutputFormat};
use crate::protocol::*;
use crate::stream_parser::{Piece, StreamParser};
use anyhow::Result;
use chrono::Utc;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

const MAX_REPLY_TOKENS: u32 = 16_000;
/// Aunque el modelo admita un millón de tokens, no se manda más historial.
const MAX_HISTORY_TOKENS: usize = 150_000;
/// Lo que se recuerda de un archivo al seguir hablando: el agente puede releerlo.
const MAX_FILE_CHARS: usize = 12_000;
const SAVE_EVERY: Duration = Duration::from_millis(800);

const PROMPT: &str = "Eres Nova, el asistente personal del usuario, y trabajas en su propio equipo. Responde en su \
idioma, con claridad y sin relleno. Usa Markdown cuando ayude a leer.

Cuando el resultado sea un documento, un programa, una página, un correo o un esquema que el usuario querrá ver \
aparte o reutilizar, escríbelo dentro de una etiqueta:
<artifact kind=\"code|document|html|email|diagram\" title=\"Título corto\" language=\"lenguaje si es código\">
contenido completo
</artifact>
Los de tipo «document» se escriben en Markdown, y el usuario puede guardarlos desde ahí como Word o PDF, y como Excel \
si llevan tablas: si pide uno de esos formatos, usa ese tipo. Los de tipo «diagram» se escriben en SVG y los de tipo «html» son una página completa sin recursos externos. No uses \
la etiqueta para respuestas cortas, y no repitas fuera lo que ya está dentro. Para cambiar un artefacto anterior, \
escríbelo entero otra vez con el mismo título.

En este modo no puedes ejecutar nada en el equipo ni enseñar imágenes de internet. Si hace falta actuar (abrir \
aplicaciones o páginas, buscar imágenes, archivos, comandos, correo, pantalla), dile al usuario que active el modo \
Agente, que sí puede hacerlo.";

/// Estimación prudente: en español salen algo más de tres letras por token.
pub fn estimate_tokens(text: &str) -> usize {
    text.chars().count() / 3 + 1
}

pub fn title_from(text: &str) -> String {
    let line = text.lines().find(|line| !line.trim().is_empty()).unwrap_or("Conversación").trim();
    let mut title: String = line.chars().take(60).collect();
    if line.chars().count() > 60 {
        title.push('…');
    }
    title
}

/// Construye la respuesta según llega y la reparte entre chat y artefactos.
pub struct ReplyWriter {
    brain: Arc<Brain>,
    message: ChatMessage,
    parser: StreamParser,
    artifact: Option<Artifact>,
    known: Vec<Artifact>,
    saved_at: Instant,
}

impl ReplyWriter {
    pub fn start(brain: &Arc<Brain>, conversation_id: &str, run_id: &str) -> Result<Self> {
        let message = ChatMessage {
            id: new_id(),
            conversation_id: conversation_id.into(),
            role: Role::Assistant,
            content: String::new(),
            run_id: Some(run_id.into()),
            error: None,
            created_at: Utc::now(),
        };
        brain.store.save_message(&message)?;
        brain.emit(ServerEvent::MessageStarted { message: message.clone() });
        Ok(Self {
            brain: Arc::clone(brain),
            known: brain.store.artifacts(conversation_id)?,
            message,
            parser: StreamParser::default(),
            artifact: None,
            saved_at: Instant::now(),
        })
    }

    pub fn push(&mut self, chunk: &str) -> Result<()> {
        for piece in self.parser.push(chunk) {
            self.apply(piece)?;
        }
        // Quien se conecte a mitad de la respuesta la verá casi al día.
        if self.saved_at.elapsed() > SAVE_EVERY {
            self.saved_at = Instant::now();
            self.brain.store.save_message(&self.message)?;
            if let Some(artifact) = &self.artifact {
                self.brain.store.save_artifact(artifact)?;
            }
        }
        Ok(())
    }

    fn write(&mut self, delta: String) {
        self.message.content.push_str(&delta);
        self.brain.emit(ServerEvent::TokenDelta {
            conversation_id: self.message.conversation_id.clone(),
            message_id: self.message.id.clone(),
            delta,
        });
    }

    fn apply(&mut self, piece: Piece) -> Result<()> {
        match piece {
            Piece::Text(text) => self.write(text),
            Piece::ArtifactStart { kind, title, language } => {
                // El mismo título en la misma conversación es una versión nueva.
                let id = self
                    .known
                    .iter()
                    .rev()
                    .find(|artifact| artifact.title == title && !artifact.kind.is_file())
                    .map_or_else(new_id, |artifact| artifact.id.clone());
                let artifact = Artifact {
                    id,
                    conversation_id: self.message.conversation_id.clone(),
                    title,
                    kind: match ArtifactKind::parse(&kind) {
                        // Una imagen no se puede escribir como texto.
                        ArtifactKind::Image => ArtifactKind::Document,
                        kind => kind,
                    },
                    language,
                    content: String::new(),
                    updated_at: Utc::now(),
                };
                self.brain.emit(ServerEvent::ArtifactStarted { artifact: artifact.clone() });
                self.write(format!("[[artifact:{}]]", artifact.id));
                self.artifact = Some(artifact);
            }
            Piece::ArtifactDelta(delta) => {
                if let Some(artifact) = &mut self.artifact {
                    artifact.content.push_str(&delta);
                    self.brain.emit(ServerEvent::ArtifactDelta { artifact_id: artifact.id.clone(), delta });
                }
            }
            Piece::ArtifactEnd => {
                if let Some(mut artifact) = self.artifact.take() {
                    artifact.updated_at = Utc::now();
                    self.brain.store.save_artifact(&artifact)?;
                    self.brain.emit(ServerEvent::ArtifactCompleted { artifact: artifact.clone() });
                    self.known.push(artifact);
                }
            }
        }
        Ok(())
    }

    /// Cierra el mensaje, con el error si lo hubo, y lo guarda.
    pub fn finish(mut self, error: Option<String>) -> Result<()> {
        for piece in self.parser.finish() {
            self.apply(piece)?;
        }
        self.message.content = self.message.content.trim().to_string();
        self.message.error = error;
        self.brain.store.save_message(&self.message)?;
        self.brain.emit(ServerEvent::MessageCompleted { message: self.message });
        Ok(())
    }
}

/// Historial listo para el modelo, con los artefactos en su sitio y recortado
/// por el principio para que quepa.
pub fn history(brain: &Brain, conversation_id: &str, budget: usize) -> Result<Vec<EngineMessage>> {
    let artifacts = brain.store.artifacts(conversation_id)?;
    let messages = brain.store.messages(conversation_id)?;
    let mut picked = Vec::new();
    let mut used = 0;
    // Solo la última mención de cada artefacto lleva el contenido.
    let mut expanded: Vec<&str> = Vec::new();
    for message in messages.iter().rev() {
        let mut text = message.content.clone();
        for artifact in &artifacts {
            let mark = format!("[[artifact:{}]]", artifact.id);
            if !text.contains(&mark) {
                continue;
            }
            let shown = if artifact.kind == ArtifactKind::Image {
                format!("[imagen enseñada al usuario: «{}»]", artifact.title)
            } else if artifact.kind.is_file() && expanded.contains(&artifact.id.as_str()) {
                format!("[archivo «{}», enseñado también más adelante]", artifact.title)
            } else if artifact.kind.is_file() {
                expanded.push(&artifact.id);
                let path = brain.store.file_path(&artifact.id)?.unwrap_or_default();
                let content = match artifact.kind {
                    ArtifactKind::Sheet => crate::office::sheet::grid_text(&artifact.content),
                    _ => artifact.content.clone(),
                };
                let content = crate::tools::clip(&content, MAX_FILE_CHARS);
                format!("[archivo guardado en {path}, que el usuario puede abrir y descargar. Contenido:]\n{content}\n[fin del archivo]")
            } else if expanded.contains(&artifact.id.as_str()) {
                format!("[versión anterior de «{}»]", artifact.title)
            } else {
                expanded.push(&artifact.id);
                format!("<artifact title=\"{}\">\n{}\n</artifact>", artifact.title, artifact.content)
            };
            text = text.replace(&mark, &shown);
        }
        if let Some(error) = message.error.as_ref().filter(|_| text.trim().is_empty()) {
            text = format!("[No hubo respuesta: {error}]");
        }
        if text.trim().is_empty() {
            continue;
        }
        used += estimate_tokens(&text);
        if used > budget && !picked.is_empty() {
            break;
        }
        // El último mensaje siempre va, aunque haya que recortarlo.
        if used > budget {
            text = text.chars().take(budget * 3).collect();
        }
        picked.push(EngineMessage::new(message.role, text));
    }
    picked.reverse();
    // Las API exigen que empiece el usuario.
    while picked.first().is_some_and(|message| message.role != Role::User) {
        picked.remove(0);
    }
    Ok(picked)
}

pub fn context_note(memories: &[String]) -> String {
    let mut note = format!("Fecha y hora: {}.", chrono::Local::now().format("%A %d/%m/%Y %H:%M"));
    if !memories.is_empty() {
        note.push_str("\nLo que sabes del usuario y puede venir al caso:\n");
        for memory in memories {
            note.push_str(&format!("- {memory}\n"));
        }
    }
    note
}

pub async fn reply(brain: &Arc<Brain>, conversation_id: &str, run_id: &str, cancel: CancellationToken) -> AgentStatus {
    let mut writer = match ReplyWriter::start(brain, conversation_id, run_id) {
        Ok(writer) => writer,
        Err(error) => {
            brain.notice(NoticeLevel::Error, format!("No se pudo guardar la respuesta: {error:#}"));
            return AgentStatus::Failed;
        }
    };
    let outcome = generate(brain, conversation_id, &mut writer, cancel.clone()).await;
    let (status, error) = match outcome {
        Ok(()) => (AgentStatus::Succeeded, None),
        Err(_) if cancel.is_cancelled() => (AgentStatus::Cancelled, None),
        Err(error) => (AgentStatus::Failed, Some(format!("{error:#}"))),
    };
    if let Err(error) = writer.finish(error) {
        brain.notice(NoticeLevel::Error, format!("No se pudo guardar la respuesta: {error:#}"));
        return AgentStatus::Failed;
    }
    status
}

async fn generate(
    brain: &Arc<Brain>,
    conversation_id: &str,
    writer: &mut ReplyWriter,
    cancel: CancellationToken,
) -> Result<()> {
    let engine = brain.engines.interactive()?;
    let window = engine.context_window();
    let max_tokens = MAX_REPLY_TOKENS.min((window / 3) as u32);
    let done = crate::agent_loop::earlier_steps(brain, conversation_id, None)?;
    let budget = window
        .saturating_sub(max_tokens as usize + estimate_tokens(PROMPT) + estimate_tokens(&done) + 600)
        .clamp(500, MAX_HISTORY_TOKENS);
    let messages = history(brain, conversation_id, budget)?;
    let question = messages.last().map(|message| message.text.clone()).unwrap_or_default();
    let memories = brain.recall(&question, 5).await;
    let request = GenerateRequest {
        system: format!("{PROMPT}\n\n{}\n\n{done}", context_note(&memories)),
        messages,
        max_tokens,
        format: OutputFormat::Text,
    };
    let (sink, mut tokens) = mpsc::unbounded_channel::<String>();
    let work = engine.generate(request, Some(sink), cancel);
    tokio::pin!(work);
    let outcome = loop {
        tokio::select! {
            biased;
            Some(token) = tokens.recv() => writer.push(&token)?,
            outcome = &mut work => break outcome,
        }
    };
    // Lo que quedara en el canal cuando el motor terminó.
    while let Ok(token) = tokens.try_recv() {
        writer.push(&token)?;
    }
    outcome.map(|_| ())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::{wait_for, TestBrain};

    async fn say(test: &TestBrain, conversation: Option<String>, text: &str) -> (String, ChatMessage) {
        let mut events = test.brain.subscribe();
        let id = test.brain.send_chat(conversation, text, ChatMode::Chat).unwrap();
        let reply = wait_for(&mut events, |event| match event {
            ServerEvent::MessageCompleted { message } if message.role == Role::Assistant => Some(message.clone()),
            _ => None,
        })
        .await;
        wait_for(&mut events, |event| matches!(event, ServerEvent::RunFinished { .. }).then_some(())).await;
        (id, reply)
    }

    #[tokio::test]
    async fn artifacts_are_split_from_the_reply_and_updated_by_title() {
        let test = TestBrain::new(&[
            "Aquí tienes: <artifact kind=\"code\" title=\"Suma\" language=\"rust\">fn a() {}</artifact> Listo.",
            "<artifact kind=\"code\" title=\"Suma\" language=\"rust\">fn b() {}</artifact>",
        ]);
        let (id, reply) = say(&test, None, "Escribe una función").await;
        assert!(reply.content.starts_with("Aquí tienes: [[artifact:") && reply.content.ends_with("]] Listo."));
        say(&test, Some(id.clone()), "Cámbiala").await;
        let artifacts = test.brain.store.artifacts(&id).unwrap();
        assert_eq!(artifacts.len(), 1);
        assert_eq!(artifacts[0].content, "fn b() {}");

        let requests = test.engine.requests.lock().unwrap();
        assert!(requests[1].messages[1].text.contains("fn a() {}"), "el modelo ve el artefacto anterior");
        assert_eq!(requests[1].messages.len(), 3);
    }

    #[tokio::test]
    async fn an_engine_error_is_shown_in_the_message() {
        let test = TestBrain::new(&[]);
        let (_, reply) = say(&test, None, "hola").await;
        assert!(reply.error.unwrap().contains("guion"));
        assert!(!test.brain.busy());
    }

    #[test]
    fn long_histories_lose_the_oldest_messages() {
        let test = TestBrain::new(&[]);
        let conversation = Conversation { id: "c".into(), title: "t".into(), updated_at: Utc::now() };
        test.brain.store.save_conversation(&conversation).unwrap();
        for index in 0..10 {
            test.brain
                .store
                .save_message(&ChatMessage {
                    id: index.to_string(),
                    conversation_id: "c".into(),
                    role: if index % 2 == 0 { Role::User } else { Role::Assistant },
                    content: format!("{index} {}", "x".repeat(297)),
                    run_id: None,
                    error: None,
                    created_at: Utc::now(),
                })
                .unwrap();
        }
        let picked = history(&test.brain, "c", 420).unwrap();
        assert_eq!(picked[0].role, Role::User);
        assert!(picked.len() < 5 && picked.last().unwrap().text.starts_with('9'));
    }

    #[test]
    fn titles_are_short() {
        assert_eq!(title_from("\n Hola \nmás"), "Hola");
        assert_eq!(title_from(&"a".repeat(80)).chars().count(), 61);
    }
}

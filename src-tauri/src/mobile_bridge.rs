//! Avisos fuera de la app: Telegram en los dos sentidos y ntfy.

use crate::attachments::Attachments;
use crate::brain::Brain;
use crate::proactive_watcher::resolve_alert;
use crate::protocol::*;
use crate::server;
use crate::settings::BridgeSettings;
use crate::telegram::{escape, is_unauthorized, Button, ButtonAction, Incoming, Keyboard, Telegram};
use anyhow::{bail, Context, Result};
use serde::Serialize;
use std::collections::HashMap;
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::sync::broadcast::error::RecvError;
use tokio_util::sync::CancellationToken;

const POLL_SECS: u64 = 50;
const PAIRING_TIME: Duration = Duration::from_secs(600);

/// Código de un solo uso para enlazar el chat de Telegram del usuario.
#[derive(Debug, Clone, Serialize)]
pub struct Pairing {
    pub bot: String,
    pub code: String,
    pub url: String,
}

#[derive(Default)]
struct Chat {
    /// Mensaje de Telegram de cada aviso, para actualizarlo cuando se resuelva.
    alerts: HashMap<String, i64>,
    interventions: HashMap<String, i64>,
    conversation: Option<String>,
}

pub struct Bridge {
    brain: Arc<Brain>,
    pairing: Mutex<Option<(String, Instant)>>,
    chat: Mutex<Chat>,
}

fn button(text: &str, data: String) -> Button {
    Button { text: text.into(), action: ButtonAction::Callback(data) }
}

impl Bridge {
    pub fn new(brain: Arc<Brain>) -> Arc<Self> {
        Arc::new(Self { brain, pairing: Mutex::default(), chat: Mutex::default() })
    }

    fn telegram(&self) -> Result<Telegram> {
        let token = self
            .brain
            .secrets
            .get("telegram_bot_token")?
            .filter(|token| !token.trim().is_empty())
            .context("Falta el token del bot de Telegram. Créalo con @BotFather y pégalo en Ajustes › Avisos.")?;
        Telegram::new(self.brain.http.clone(), token.trim())
    }

    /// Prepara el enlace con el chat del usuario y activa Telegram.
    pub async fn start_pairing(&self) -> Result<Pairing> {
        let bot = self.telegram()?.me().await?;
        let code = new_id().replace('-', "");
        *self.pairing.lock().unwrap() = Some((code.clone(), Instant::now()));
        let mut settings = self.brain.settings();
        settings.bridge.telegram_enabled = true;
        self.brain.save_settings(settings)?;
        Ok(Pairing { url: format!("https://t.me/{bot}?start={code}"), bot, code })
    }

    pub async fn run(self: Arc<Self>, stop: CancellationToken) {
        tokio::join!(self.listen(&stop), self.announce(&stop));
    }

    // -------------------------------------------------- De Telegram a Nova ---

    async fn listen(&self, stop: &CancellationToken) {
        let mut config = self.brain.config_version.subscribe();
        let mut offset = 0;
        let mut wait = Duration::from_secs(2);
        loop {
            config.mark_unchanged();
            let telegram = if self.brain.settings().bridge.telegram_enabled { self.telegram().ok() } else { None };
            let Some(telegram) = telegram else {
                tokio::select! {
                    changed = config.changed() => if changed.is_err() { return },
                    _ = stop.cancelled() => return,
                }
                continue;
            };
            let updates = tokio::select! {
                updates = telegram.updates(offset, POLL_SECS) => updates,
                _ = config.changed() => continue,
                _ = stop.cancelled() => return,
            };
            match updates {
                Ok((incoming, next)) => {
                    offset = next;
                    wait = Duration::from_secs(2);
                    for message in incoming {
                        if let Err(error) = self.receive(&telegram, message).await {
                            tracing::warn!(%error, "mensaje de Telegram sin atender");
                        }
                    }
                }
                Err(error) => {
                    if is_unauthorized(&error) {
                        self.brain.notice(NoticeLevel::Error, "Telegram rechaza el token del bot. Revísalo en Ajustes › Avisos.");
                        wait = Duration::from_secs(300);
                    }
                    tracing::warn!(%error, "Telegram no responde");
                    tokio::select! {
                        _ = tokio::time::sleep(wait) => {}
                        _ = config.changed() => {}
                        _ = stop.cancelled() => return,
                    }
                    wait = (wait * 2).min(Duration::from_secs(300));
                }
            }
        }
    }

    async fn receive(&self, telegram: &Telegram, incoming: Incoming) -> Result<()> {
        let owner = self.brain.settings().bridge.telegram_chat_id;
        match incoming {
            Incoming::Message { chat_id, private, text, reply_to, .. } => {
                if private {
                    if let Some(code) = text.strip_prefix("/start ") {
                        if self.pair(chat_id, code.trim())? {
                            telegram
                                .send(
                                    chat_id,
                                    "<b>Nova está enlazada.</b>\nTe avisaré aquí de lo importante. También puedes \
                                     escribirme un objetivo y lo resolveré en tu equipo.\n\n/nuevo empieza otra \
                                     conversación\n/parar detiene lo que esté en marcha\n/estado resume cómo está todo",
                                    &Vec::new(),
                                )
                                .await?;
                            return Ok(());
                        }
                    }
                }
                // Nadie más puede hablar con el bot, ni saber que existe.
                if owner != Some(chat_id) {
                    return Ok(());
                }
                if let Err(error) = self.obey(telegram, chat_id, &text, reply_to).await {
                    telegram.send(chat_id, &escape(&format!("{error:#}")), &Vec::new()).await?;
                }
            }
            Incoming::Callback { id, chat_id, data, .. } => {
                if owner != Some(chat_id) {
                    return Ok(());
                }
                let answer = match self.press(telegram, chat_id, &data).await {
                    Ok(answer) => answer,
                    Err(error) => format!("{error:#}"),
                };
                telegram.answer_callback(&id, &answer).await?;
            }
        }
        Ok(())
    }

    fn pair(&self, chat_id: i64, code: &str) -> Result<bool> {
        let valid = {
            let mut pairing = self.pairing.lock().unwrap();
            let valid = pairing
                .as_ref()
                .is_some_and(|(expected, at)| at.elapsed() < PAIRING_TIME && server::same_secret(expected, code));
            if valid {
                *pairing = None;
            }
            valid
        };
        if valid {
            let mut settings = self.brain.settings();
            settings.bridge.telegram_chat_id = Some(chat_id);
            self.brain.save_settings(settings)?;
            self.brain.notice(NoticeLevel::Info, "Telegram enlazado.");
        }
        Ok(valid)
    }

    async fn obey(&self, telegram: &Telegram, chat_id: i64, text: &str, reply_to: Option<i64>) -> Result<()> {
        match text.trim() {
            "/start" | "/ayuda" | "/help" => {
                let help = "Escríbeme un objetivo. /nuevo, /parar y /estado también funcionan.";
                telegram.send(chat_id, help, &Vec::new()).await?;
            }
            "/nuevo" => {
                self.chat.lock().unwrap().conversation = None;
                telegram.send(chat_id, "Empezamos de cero.", &Vec::new()).await?;
            }
            "/parar" => {
                self.brain.cancel_all();
                telegram.send(chat_id, "Parado.", &Vec::new()).await?;
            }
            "/estado" => {
                let snapshot = self.brain.snapshot()?;
                let pending = snapshot.alerts.iter().filter(|alert| alert.status == AlertStatus::Pending).count();
                let engine =
                    if snapshot.engine.engine.is_empty() { "sin configurar" } else { &snapshot.engine.engine };
                let summary = format!(
                    "<b>{}</b>\nModelo: {}\nObjetivos en marcha: {}\nAvisos pendientes: {pending}\nCuentas de correo: {}",
                    escape(&snapshot.node_name),
                    escape(engine),
                    snapshot.active_runs.len(),
                    snapshot.accounts.len()
                );
                telegram.send(chat_id, &summary, &Vec::new()).await?;
            }
            text => {
                if let Some(question) = self.question_for(reply_to)? {
                    let answer = InterventionAnswer::Text { text: text.into() };
                    return self.brain.answer(&question, answer);
                }
                let conversation = self.chat.lock().unwrap().conversation.clone();
                // La conversación pudo borrarse desde la app.
                let conversation = match conversation {
                    Some(id) if self.brain.store.conversation(&id)?.is_some() => Some(id),
                    _ => None,
                };
                let id = self.brain.send_chat(conversation, text, ChatMode::Agent, Attachments::default())?;
                self.chat.lock().unwrap().conversation = Some(id);
            }
        }
        Ok(())
    }

    /// Pregunta a la que responde un texto: la citada o la única pendiente.
    fn question_for(&self, reply_to: Option<i64>) -> Result<Option<String>> {
        let known: Vec<(String, i64)> =
            self.chat.lock().unwrap().interventions.iter().map(|(id, message)| (id.clone(), *message)).collect();
        let open: Vec<(String, i64)> = known
            .into_iter()
            .filter(|(id, _)| {
                self.brain.intervention(id).is_some_and(|pending| pending.kind == InterventionKind::Question)
            })
            .collect();
        if let Some((id, _)) = open.iter().find(|(_, message)| Some(*message) == reply_to) {
            return Ok(Some(id.clone()));
        }
        match open.as_slice() {
            [] => Ok(None),
            [(id, _)] => Ok(Some(id.clone())),
            _ => bail!("Hay varias preguntas abiertas. Responde citando el mensaje de la que quieras contestar."),
        }
    }

    async fn press(&self, telegram: &Telegram, chat_id: i64, data: &str) -> Result<String> {
        let (action, rest) = data.split_once(':').context("Botón desconocido.")?;
        let done = match action {
            "send" => resolve_alert(&self.brain, rest, AlertAction::ApproveAndSend, None).await.map(|_| "Enviado"),
            "draft" => {
                resolve_alert(&self.brain, rest, AlertAction::SaveDraft, None).await.map(|_| "Borrador guardado")
            }
            "ignore" => resolve_alert(&self.brain, rest, AlertAction::Ignore, None).await.map(|_| "Ignorado"),
            "yes" => self.brain.answer(rest, InterventionAnswer::Approve).map(|()| "Aprobado"),
            "no" => self.brain.answer(rest, InterventionAnswer::Reject { reason: None }).map(|()| "Rechazado"),
            "view" => {
                let alert = self.brain.store.alert(rest)?.context("Ese aviso ya no existe.")?;
                let draft = alert.draft.unwrap_or_else(|| "(sin borrador)".into());
                telegram
                    .send(
                        chat_id,
                        &format!("<b>{}</b>\n\n<pre>{}</pre>", escape(&alert.subject), escape(&draft)),
                        &Vec::new(),
                    )
                    .await?;
                Ok("Aquí lo tienes")
            }
            option => {
                let index: usize = option.parse().context("Botón desconocido.")?;
                let intervention = self.brain.intervention(rest).context("Esa pregunta ya está resuelta.")?;
                let text = intervention.options.get(index).context("Botón desconocido.")?.clone();
                self.brain.answer(rest, InterventionAnswer::Text { text }).map(|()| "Recibido")
            }
        }?;
        Ok(done.into())
    }

    // -------------------------------------------------- De Nova a Telegram ---

    async fn announce(&self, stop: &CancellationToken) {
        let mut events = self.brain.subscribe();
        loop {
            let event = tokio::select! {
                event = events.recv() => event,
                _ = stop.cancelled() => return,
            };
            let event = match event {
                Ok(event) => event,
                Err(RecvError::Lagged(missed)) => {
                    tracing::warn!(missed, "avisos externos: se han perdido eventos");
                    continue;
                }
                Err(RecvError::Closed) => return,
            };
            let settings = self.brain.settings().bridge;
            if settings.ntfy_enabled {
                if let Err(error) = self.push_ntfy(&settings, &event).await {
                    tracing::warn!(%error, "ntfy no ha aceptado el aviso");
                }
            }
            if let Some(chat_id) = settings.telegram_chat_id.filter(|_| settings.telegram_enabled) {
                if let Err(error) = self.push_telegram(chat_id, event).await {
                    tracing::warn!(%error, "no se pudo avisar por Telegram");
                }
            }
        }
    }

    async fn push_telegram(&self, chat_id: i64, event: ServerEvent) -> Result<()> {
        match event {
            ServerEvent::AlertUpserted { alert } => {
                let known = self.chat.lock().unwrap().alerts.get(&alert.id).copied();
                let (html, keyboard) = self.alert_message(&alert);
                match known {
                    Some(message) => self.telegram()?.edit(chat_id, message, &html, &keyboard).await?,
                    None if alert.status == AlertStatus::Pending => {
                        let message = self.telegram()?.send(chat_id, &html, &keyboard).await?;
                        self.chat.lock().unwrap().alerts.insert(alert.id, message);
                    }
                    None => {}
                }
            }
            ServerEvent::InterventionRequested { intervention } => {
                let (html, keyboard) = intervention_message(&intervention);
                let message = self.telegram()?.send(chat_id, &html, &keyboard).await?;
                self.chat.lock().unwrap().interventions.insert(intervention.id, message);
            }
            ServerEvent::InterventionResolved { intervention_id } => {
                let message = self.chat.lock().unwrap().interventions.remove(&intervention_id);
                if let Some(message) = message {
                    self.telegram()?.edit(chat_id, message, "<i>Pregunta resuelta.</i>", &Vec::new()).await?;
                }
            }
            ServerEvent::MessageCompleted { message } if message.role == Role::Assistant => {
                if self.chat.lock().unwrap().conversation.as_ref() != Some(&message.conversation_id) {
                    return Ok(());
                }
                let mut text = message.content;
                for artifact in self.brain.store.artifacts(&message.conversation_id)? {
                    let icon = match artifact.kind {
                        ArtifactKind::Image => "🖼️",
                        ArtifactKind::Sheet => "📊",
                        _ => "📄",
                    };
                    text = text.replace(
                        &format!("[[artifact:{}]]", artifact.id),
                        &format!("{icon} {} (ábrelo en la app)", artifact.title),
                    );
                }
                if let Some(error) = message.error {
                    text = format!("{text}\n\n⚠️ {error}");
                }
                if !text.trim().is_empty() {
                    self.telegram()?.send(chat_id, &escape(text.trim()), &Vec::new()).await?;
                }
            }
            _ => {}
        }
        Ok(())
    }

    fn alert_message(&self, alert: &ProactiveAlert) -> (String, Keyboard) {
        let icon = match alert.kind {
            AlertKind::Unanswered => "⏳",
            AlertKind::Critical => "🔴",
            AlertKind::Delivery => "📦",
            AlertKind::Promotion => "🏷️",
        };
        let mut html = format!(
            "{icon} <b>{}</b>\n{}\n\n<b>De:</b> {}\n<b>Asunto:</b> {}",
            escape(&alert.title),
            escape(&alert.summary),
            escape(&alert.from),
            escape(&alert.subject)
        );
        if let Some(draft) = &alert.draft {
            // Lo que se apruebe desde aquí se tiene que ver entero.
            html.push_str(&format!("\n\n<b>Borrador para {}:</b>\n<pre>{}</pre>", escape(&alert.reply_to), escape(draft)));
        }
        if let Some(error) = &alert.error {
            html.push_str(&format!("\n\n⚠️ {}", escape(error)));
        }
        let state = match alert.status {
            AlertStatus::Pending => None,
            AlertStatus::Sending => Some("Enviando…"),
            AlertStatus::Sent => Some("✅ Enviado"),
            AlertStatus::Drafted => Some("✅ Guardado en borradores"),
            AlertStatus::Ignored => Some("Ignorado"),
        };
        if let Some(state) = state {
            html.push_str(&format!("\n\n<b>{state}</b>"));
            return (html, Vec::new());
        }
        let mut keyboard = Vec::new();
        // Si el mensaje no cabe, se recorta y no se puede aprobar a ciegas.
        if alert.draft.is_some() && html.chars().count() <= 4_000 {
            keyboard.push(vec![
                button("Aprobar y enviar", format!("send:{}", alert.id)),
                button("Guardar borrador", format!("draft:{}", alert.id)),
            ]);
        }
        let view = match server::public_url(&self.brain.settings().server) {
            Some(base) => {
                Button { text: "Ver en la app".into(), action: ButtonAction::Url(format!("{base}/open/{}", alert.id)) }
            }
            None => button("Ver borrador", format!("view:{}", alert.id)),
        };
        keyboard.push(vec![view, button("Ignorar", format!("ignore:{}", alert.id))]);
        (html, keyboard)
    }

    // ---------------------------------------------------------------- ntfy ---

    async fn push_ntfy(&self, settings: &BridgeSettings, event: &ServerEvent) -> Result<()> {
        // Un tema de ntfy lo lee cualquiera que sepa su nombre: el detalle se
        // queda en la app.
        let (title, message, priority, tag, click) = match event {
            ServerEvent::AlertUpserted { alert } if alert.status == AlertStatus::Pending && alert.error.is_none() => {
                let (text, priority, tag) = match alert.kind {
                    AlertKind::Critical => ("Hay un correo importante.", 5, "rotating_light"),
                    AlertKind::Unanswered => ("Alguien espera tu respuesta.", 3, "hourglass"),
                    AlertKind::Delivery => ("Hay novedades de un envío.", 3, "package"),
                    AlertKind::Promotion => ("Una oferta encaja con tus intereses.", 2, "label"),
                };
                ("Nova", text, priority, tag, format!("nova://alert/{}", alert.id))
            }
            ServerEvent::InterventionRequested { intervention } => {
                let text = match intervention.kind {
                    InterventionKind::Approval => "Necesito tu permiso para seguir.",
                    InterventionKind::Question => "Tengo una pregunta para ti.",
                };
                let click = format!("nova://conversation/{}", intervention.conversation_id);
                ("Nova te necesita", text, 4, "raising_hand", click)
            }
            _ => return Ok(()),
        };
        self.send_ntfy(settings, title, message, priority, tag, &click).await
    }

    async fn send_ntfy(
        &self,
        settings: &BridgeSettings,
        title: &str,
        message: &str,
        priority: u8,
        tag: &str,
        click: &str,
    ) -> Result<()> {
        if settings.ntfy_topic.trim().is_empty() {
            bail!("Falta el tema de ntfy.");
        }
        let mut request = self.brain.http.post(settings.ntfy_url.trim()).json(&serde_json::json!({
            "topic": settings.ntfy_topic.trim(),
            "title": title,
            "message": message,
            "priority": priority,
            "tags": [tag],
            "click": click,
        }));
        if let Some(token) = self.brain.secrets.get("ntfy_token")?.filter(|token| !token.is_empty()) {
            request = request.bearer_auth(token);
        }
        request.send().await?.error_for_status()?;
        Ok(())
    }

    /// Aviso de prueba por todos los canales activos.
    pub async fn test(&self) -> Result<()> {
        let settings = self.brain.settings().bridge;
        let mut sent = false;
        if let Some(chat_id) = settings.telegram_chat_id.filter(|_| settings.telegram_enabled) {
            self.telegram()?.send(chat_id, "Prueba de Nova: los avisos llegan bien.", &Vec::new()).await?;
            sent = true;
        }
        if settings.ntfy_enabled {
            self.send_ntfy(&settings, "Nova", "Prueba: los avisos llegan bien.", 3, "white_check_mark", "nova://alerts")
                .await?;
            sent = true;
        }
        if !sent {
            bail!("No hay ningún canal de avisos activo.");
        }
        Ok(())
    }
}

fn intervention_message(intervention: &Intervention) -> (String, Keyboard) {
    let mut html = format!("🙋 <b>{}</b>", escape(&intervention.question));
    let detail = intervention.detail.as_deref().unwrap_or_default();
    if !detail.is_empty() {
        html.push_str(&format!("\n\n<pre>{}</pre>", escape(detail)));
    }
    let id = &intervention.id;
    let keyboard = match intervention.kind {
        InterventionKind::Approval if html.chars().count() > 4_000 => {
            html = format!(
                "🙋 <b>{}</b>\n\nEl detalle es demasiado largo para Telegram. Ábrelo en la app para aprobarlo.",
                escape(&intervention.question)
            );
            vec![vec![button("Rechazar", format!("no:{id}"))]]
        }
        InterventionKind::Approval => {
            vec![vec![button("Aprobar", format!("yes:{id}")), button("Rechazar", format!("no:{id}"))]]
        }
        InterventionKind::Question => {
            if intervention.options.is_empty() {
                html.push_str("\n\nResponde a este mensaje.");
            }
            intervention
                .options
                .iter()
                .enumerate()
                .map(|(index, option)| vec![button(option, format!("{index}:{id}"))])
                .collect()
        }
    };
    (html, keyboard)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::brain::testing::TestBrain;
    use chrono::Utc;

    fn alert(draft: Option<String>) -> ProactiveAlert {
        ProactiveAlert {
            id: new_id(),
            kind: AlertKind::Unanswered,
            status: AlertStatus::Pending,
            title: "Sin <responder>".into(),
            summary: "Resumen".into(),
            account_id: "c".into(),
            account_email: "yo@x.com".into(),
            from: "Ana <ana@x.com>".into(),
            reply_to: "ana@x.com".into(),
            subject: "Hola".into(),
            message_id: "m".into(),
            thread_id: "t".into(),
            draft,
            error: None,
            received_at: Utc::now(),
            created_at: Utc::now(),
        }
    }

    fn labels(keyboard: &Keyboard) -> Vec<&str> {
        keyboard.iter().flatten().map(|button| button.text.as_str()).collect()
    }

    #[test]
    fn a_draft_can_only_be_approved_if_it_fits_on_screen() {
        let test = TestBrain::new(&[]);
        let bridge = Bridge::new(Arc::clone(&test.brain));
        let (html, keyboard) = bridge.alert_message(&alert(Some("Hola & adiós".into())));
        assert!(html.contains("Sin &lt;responder&gt;") && html.contains("Hola &amp; adiós"));
        assert!(labels(&keyboard).contains(&"Aprobar y enviar"));
        for data in keyboard.iter().flatten().filter_map(|button| match &button.action {
            ButtonAction::Callback(data) => Some(data),
            ButtonAction::Url(_) => None,
        }) {
            assert!(data.len() <= 64, "límite de Telegram");
        }
        let (_, long) = bridge.alert_message(&alert(Some("x".repeat(5_000))));
        assert!(!labels(&long).contains(&"Aprobar y enviar"));
        let done = ProactiveAlert { status: AlertStatus::Sent, ..alert(None) };
        assert!(bridge.alert_message(&done).1.is_empty());
    }

    #[test]
    fn only_the_right_code_pairs_and_only_once() {
        let test = TestBrain::new(&[]);
        let bridge = Bridge::new(Arc::clone(&test.brain));
        assert!(!bridge.pair(7, "abc").unwrap(), "sin emparejamiento en marcha");
        *bridge.pairing.lock().unwrap() = Some(("abc".into(), Instant::now()));
        assert!(!bridge.pair(7, "abd").unwrap());
        assert!(bridge.pair(7, "abc").unwrap());
        assert_eq!(test.brain.settings().bridge.telegram_chat_id, Some(7));
        assert!(!bridge.pair(8, "abc").unwrap());
    }

    #[test]
    fn long_approvals_are_not_approved_from_the_phone() {
        let intervention = Intervention {
            id: new_id(),
            run_id: "r".into(),
            node_id: "n".into(),
            conversation_id: "c".into(),
            kind: InterventionKind::Approval,
            question: "¿Ejecuto?".into(),
            detail: Some("y".repeat(5_000)),
            options: Vec::new(),
            created_at: Utc::now(),
        };
        assert_eq!(labels(&intervention_message(&intervention).1), ["Rechazar"]);
        let short = Intervention { detail: Some("ls".into()), ..intervention };
        assert_eq!(labels(&intervention_message(&short).1), ["Aprobar", "Rechazar"]);
    }
}

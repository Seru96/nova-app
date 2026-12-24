use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use chrono::{DateTime, SecondsFormat, Utc};
use reqwest::header::RETRY_AFTER;
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};
use url::Url;

use crate::email::{html_to_text, tidy, EmailMessage, EmailProvider, OutgoingEmail, SyncBatch};
use crate::oauth::TokenSource;
use crate::protocol::EmailProviderKind;

const GRAPH_BASE: &str = "https://graph.microsoft.com/v1.0";

const GRAPH_PREFER: &str = r#"IdType="ImmutableId", outlook.body-content-type="text""#;

const MESSAGE_SELECT: &str = concat!(
    "id,conversationId,subject,from,replyTo,toRecipients,",
    "receivedDateTime,sentDateTime,internetMessageId,body,",
    "isDraft,internetMessageHeaders"
);

const MAX_GET_ATTEMPTS: u32 = 3;
const MAX_RETRY_AFTER_SECS: u64 = 30;
const THREAD_LIMIT: usize = 100;
const GRAPH_PAGE_LIMIT: usize = 1000;

pub struct Outlook {
    http: Client,
    tokens: Arc<dyn TokenSource>,
    base: String,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    code: String,
    message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        if self.code.is_empty() {
            write!(f, "Microsoft Graph ({}): {}", self.status, self.message)
        } else {
            write!(
                f,
                "Microsoft Graph ({}, {}): {}",
                self.status, self.code, self.message
            )
        }
    }
}

impl std::error::Error for ApiError {}

#[derive(Debug)]
struct DeltaCursor {
    inbox: String,
    sent: String,
}

impl DeltaCursor {
    fn parse(raw: &str) -> Option<Self> {
        let value: Value = serde_json::from_str(raw).ok()?;

        let inbox = value.get("inbox")?.as_str()?.trim();
        let sent = value.get("sent")?.as_str()?.trim();

        if inbox.is_empty() || sent.is_empty() {
            return None;
        }

        Some(Self {
            inbox: inbox.to_owned(),
            sent: sent.to_owned(),
        })
    }

    fn encode(&self) -> String {
        json!({
            "inbox": self.inbox,
            "sent": self.sent
        })
        .to_string()
    }
}

#[derive(Debug)]
struct FolderDelta {
    messages: Vec<EmailMessage>,
    delta_link: String,
}

fn is_expired_cursor(error: &anyhow::Error) -> bool {
    error.downcast_ref::<ApiError>().is_some_and(|error| {
        error.status == StatusCode::GONE
            || (error.status == StatusCode::BAD_REQUEST
                && error.code.to_ascii_lowercase().contains("syncstate"))
    })
}

fn retry_after(value: Option<&reqwest::header::HeaderValue>) -> Option<Duration> {
    let value = value?.to_str().ok()?.trim();

    if let Ok(seconds) = value.parse::<u64>() {
        return Some(Duration::from_secs(seconds.min(MAX_RETRY_AFTER_SECS)));
    }

    // Retry-After también admite una fecha HTTP.
    let date = DateTime::parse_from_rfc2822(value)
        .ok()?
        .with_timezone(&Utc);

    let delay = date
        .signed_duration_since(Utc::now())
        .to_std()
        .unwrap_or_default();

    Some(delay.min(Duration::from_secs(MAX_RETRY_AFTER_SECS)))
}

impl Outlook {
    pub fn new(http: Client, tokens: Arc<dyn TokenSource>) -> Self {
        Self::with_base(http, tokens, GRAPH_BASE.to_owned())
    }

    pub fn with_base(http: Client, tokens: Arc<dyn TokenSource>, base: String) -> Self {
        Self {
            http,
            tokens,
            base: base.trim_end_matches('/').to_owned(),
        }
    }

    fn base_url(&self) -> Result<Url> {
        let url = Url::parse(&self.base).context("La URL base de Microsoft Graph no es válida")?;

        ensure!(
            matches!(url.scheme(), "http" | "https") && url.host_str().is_some(),
            "La URL base de Microsoft Graph debe usar HTTP o HTTPS"
        );

        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "La URL base de Microsoft Graph contiene credenciales"
        );

        ensure!(
            url.query().is_none() && url.fragment().is_none(),
            "La URL base de Microsoft Graph contiene parámetros o fragmentos"
        );

        Ok(url)
    }

    fn endpoint(&self, segments: &[&str]) -> Result<Url> {
        let mut url = self.base_url()?;

        {
            let mut path = url
                .path_segments_mut()
                .map_err(|_| anyhow!("La URL base de Graph no admite segmentos"))?;

            path.pop_if_empty();

            for segment in segments {
                ensure!(
                    !segment.is_empty() && *segment != "." && *segment != "..",
                    "Segmento de ruta de Microsoft Graph inválido"
                );

                // Cada identificador ocupa un único segmento.
                path.push(segment);
            }
        }

        Ok(url)
    }

    fn validate_origin(&self, url: &Url) -> Result<()> {
        let base = self.base_url()?;

        ensure!(
            matches!(url.scheme(), "http" | "https")
                && url.host_str().is_some()
                && url.origin() == base.origin(),
            "Microsoft Graph devolvió un enlace de otro origen"
        );

        ensure!(
            url.username().is_empty() && url.password().is_none(),
            "Microsoft Graph devolvió un enlace con credenciales"
        );

        ensure!(
            url.fragment().is_none(),
            "Microsoft Graph devolvió un enlace con fragmento"
        );

        Ok(())
    }

    fn checked_link(&self, link: &str) -> Result<Url> {
        let url =
            Url::parse(link).context("Microsoft Graph devolvió un enlace absoluto inválido")?;

        self.validate_origin(&url)?;

        Ok(url)
    }

    async fn request(
        &self,
        method: Method,
        url: Url,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Value> {
        // Se comprueba el origen antes de obtener o enviar el token.
        self.validate_origin(&url)?;

        let mut refreshed = false;
        let mut get_attempt = 1u32;

        loop {
            let token = self
                .tokens
                .access_token()
                .await
                .context("No se pudo obtener el token de Microsoft Graph")?;

            let mut request = self
                .http
                .request(method.clone(), url.clone())
                .bearer_auth(token)
                .header("Prefer", GRAPH_PREFER);

            if !query.is_empty() {
                request = request.query(query);
            }

            if let Some(body) = body {
                request = request.json(body);
            }

            let response = request
                .send()
                .await
                .context("Error de conexión con Microsoft Graph")?;

            let status = response.status();

            if status == StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                drop(response);
                self.tokens.invalidate().await;
                continue;
            }

            // Un POST podría haberse completado antes del error.
            if method == Method::GET
                && (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
                && get_attempt < MAX_GET_ATTEMPTS
            {
                let delay = retry_after(response.headers().get(RETRY_AFTER))
                    .unwrap_or_else(|| Duration::from_millis(250 * (1u64 << (get_attempt - 1))));

                get_attempt += 1;
                drop(response);

                tokio::time::sleep(delay).await;
                continue;
            }

            let bytes = response
                .bytes()
                .await
                .context("No se pudo leer la respuesta de Microsoft Graph")?;

            if !status.is_success() {
                let payload = serde_json::from_slice::<Value>(&bytes).ok();

                let code = payload
                    .as_ref()
                    .and_then(|value| {
                        value
                            .pointer("/error/code")
                            .and_then(Value::as_str)
                            .or_else(|| value.get("code").and_then(Value::as_str))
                    })
                    .unwrap_or_default()
                    .to_owned();

                let message = payload
                    .as_ref()
                    .and_then(|value| {
                        value
                            .pointer("/error/message")
                            .and_then(Value::as_str)
                            .or_else(|| value.get("message").and_then(Value::as_str))
                            .or_else(|| value.get("error").and_then(Value::as_str))
                            .or_else(|| value.get("error_description").and_then(Value::as_str))
                    })
                    .map(str::to_owned)
                    .unwrap_or_else(|| {
                        let text = String::from_utf8_lossy(&bytes);
                        let text = text.trim();

                        if text.is_empty() {
                            status
                                .canonical_reason()
                                .unwrap_or("Error desconocido")
                                .to_owned()
                        } else {
                            text.chars().take(1000).collect()
                        }
                    });

                return Err(ApiError {
                    status,
                    code,
                    message,
                }
                .into());
            }

            // Graph responde 202 sin cuerpo al enviar un borrador.
            if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
                return Ok(Value::Null);
            }

            return serde_json::from_slice(&bytes)
                .context("Respuesta JSON inválida de Microsoft Graph");
        }
    }

    async fn get(&self, url: Url, query: &[(&str, String)]) -> Result<Value> {
        self.request(Method::GET, url, query, None).await
    }

    async fn post(&self, url: Url, body: Option<&Value>) -> Result<Value> {
        self.request(Method::POST, url, &[], body).await
    }

    async fn profile_address(&self) -> Result<String> {
        let url = self.endpoint(&["me"])?;

        let profile = self
            .get(url, &[("$select", "mail,userPrincipalName".to_owned())])
            .await?;

        for field in ["mail", "userPrincipalName"] {
            if let Some(address) = profile
                .get(field)
                .and_then(Value::as_str)
                .map(str::trim)
                .filter(|address| !address.is_empty())
            {
                return Ok(address.to_owned());
            }
        }

        bail!("Microsoft Graph no devolvió la dirección de correo del usuario")
    }

    fn initial_delta_url(&self, folder: &str, since: &str) -> Result<Url> {
        let mut url = self.endpoint(&["me", "mailFolders", folder, "messages", "delta"])?;

        url.query_pairs_mut()
            .append_pair("$select", MESSAGE_SELECT)
            .append_pair("$filter", &format!("receivedDateTime ge {since}"));

        Ok(url)
    }

    async fn folder_delta(
        &self,
        folder: &str,
        start: Url,
        own_address: &str,
    ) -> Result<FolderDelta> {
        let mut url = start;
        let mut visited = HashSet::new();
        let mut messages = Vec::new();
        let mut seen_ids = HashSet::new();

        loop {
            ensure!(
                visited.insert(url.as_str().to_owned()),
                "Microsoft Graph devolvió una página delta repetida"
            );

            // Los enlaces delta ya contienen todos sus parámetros.
            let page = self.get(url, &[]).await?;

            for item in page_items(&page)? {
                if should_skip_message(item) {
                    continue;
                }

                let id = required_string(item, "id")?;

                if !seen_ids.insert(id.to_owned()) {
                    continue;
                }

                // Un mensaje malformado no debe bloquear la sincronización.
                let message = match parse_message(item, own_address, folder == "sentitems") {
                    Ok(message) => message,
                    Err(error) => {
                        tracing::warn!(%error, id, "mensaje de Outlook ilegible");
                        continue;
                    }
                };

                messages.push(message);
            }

            if let Some(next) = optional_link(&page, "@odata.nextLink")? {
                url = self.checked_link(next)?;
                continue;
            }

            let delta = optional_link(&page, "@odata.deltaLink")?
                .context("Microsoft Graph no devolvió @odata.deltaLink")?;

            // También se valida el enlace que se guardará en el cursor.
            self.checked_link(delta)?;

            return Ok(FolderDelta {
                messages,
                delta_link: delta.to_owned(),
            });
        }
    }

    async fn sync_folders(
        &self,
        cursor: Option<&DeltaCursor>,
        own_address: &str,
    ) -> Result<SyncBatch> {
        let (inbox_url, sent_url) = match cursor {
            Some(cursor) => {
                // Se validan ambos enlaces antes de consultar las carpetas.
                let inbox = self.checked_link(&cursor.inbox)?;
                let sent = self.checked_link(&cursor.sent)?;

                (inbox, sent)
            }
            None => {
                let since = (Utc::now() - chrono::Duration::days(3))
                    .to_rfc3339_opts(SecondsFormat::Secs, true);

                (
                    self.initial_delta_url("inbox", &since)?,
                    self.initial_delta_url("sentitems", &since)?,
                )
            }
        };

        let inbox = self.folder_delta("inbox", inbox_url, own_address).await?;

        let sent = self
            .folder_delta("sentitems", sent_url, own_address)
            .await?;

        let mut messages = inbox.messages;
        let mut positions: HashMap<String, usize> = messages
            .iter()
            .enumerate()
            .map(|(index, message)| (message.id.clone(), index))
            .collect();

        for message in sent.messages {
            if let Some(&index) = positions.get(&message.id) {
                // La carpeta de enviados confirma la autoría.
                messages[index].from_me = true;
            } else {
                positions.insert(message.id.clone(), messages.len());
                messages.push(message);
            }
        }

        let cursor = DeltaCursor {
            inbox: inbox.delta_link,
            sent: sent.delta_link,
        };

        Ok(SyncBatch {
            messages,
            cursor: Some(cursor.encode()),
        })
    }

    async fn list_messages(
        &self,
        query: Vec<(&str, String)>,
        limit: usize,
        own_address: &str,
    ) -> Result<Vec<EmailMessage>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut url = self.endpoint(&["me", "messages"])?;

        {
            let mut params = url.query_pairs_mut();

            for (key, value) in query {
                params.append_pair(key, &value);
            }
        }

        let mut messages = Vec::new();
        let mut seen_ids = HashSet::new();
        let mut visited = HashSet::new();

        loop {
            ensure!(
                visited.insert(url.as_str().to_owned()),
                "Microsoft Graph devolvió una página de mensajes repetida"
            );

            let page = self.get(url, &[]).await?;

            for item in page_items(&page)? {
                if should_skip_message(item) {
                    continue;
                }

                let id = required_string(item, "id")?;

                if !seen_ids.insert(id.to_owned()) {
                    continue;
                }

                // Un mensaje malformado no debe bloquear la sincronización.
                let message = match parse_message(item, own_address, false) {
                    Ok(message) => message,
                    Err(error) => {
                        tracing::warn!(%error, id, "mensaje de Outlook ilegible");
                        continue;
                    }
                };

                messages.push(message);

                if messages.len() == limit {
                    return Ok(messages);
                }
            }

            match optional_link(&page, "@odata.nextLink")? {
                Some(next) => url = self.checked_link(next)?,
                None => break,
            }
        }

        Ok(messages)
    }

    async fn create_message_draft(&self, email: &OutgoingEmail) -> Result<String> {
        let address = validate_recipient(&email.to)?;

        let recipients = json!([
            {
                "emailAddress": {
                    "address": address
                }
            }
        ]);

        let (url, body) = if let Some(reply) = email.reply_to.as_ref() {
            validate_message_id(&reply.id)?;

            let url = self.endpoint(&["me", "messages", &reply.id, "createReply"])?;

            let body = json!({
                "message": {
                    "toRecipients": recipients
                },
                "comment": email.body
            });

            (url, body)
        } else {
            let url = self.endpoint(&["me", "messages"])?;

            let body = json!({
                "subject": email.subject,
                "body": {
                    "contentType": "Text",
                    "content": email.body
                },
                "toRecipients": recipients
            });

            (url, body)
        };

        let draft = self.post(url, Some(&body)).await?;

        let id = required_string(&draft, "id")
            .context("Microsoft Graph no devolvió el identificador del borrador")?;

        validate_message_id(id)?;

        Ok(id.to_owned())
    }
}

#[async_trait]
impl EmailProvider for Outlook {
    fn kind(&self) -> EmailProviderKind {
        EmailProviderKind::Outlook
    }

    async fn address(&self) -> Result<String> {
        self.profile_address().await
    }

    async fn sync(&self, cursor: Option<&str>) -> Result<SyncBatch> {
        let cursor = cursor.and_then(DeltaCursor::parse);

        if let Some(cursor) = cursor.as_ref() {
            self.checked_link(&cursor.inbox)?;
            self.checked_link(&cursor.sent)?;
        }

        let own_address = self.profile_address().await?;

        match self.sync_folders(cursor.as_ref(), &own_address).await {
            Ok(batch) => Ok(batch),
            Err(error) if cursor.is_some() && is_expired_cursor(&error) => {
                // Se reinician ambas carpetas una sola vez.
                self.sync_folders(None, &own_address).await
            }
            Err(error) => Err(error),
        }
    }

    async fn thread(&self, thread_id: &str) -> Result<Vec<EmailMessage>> {
        ensure!(
            !thread_id.trim().is_empty(),
            "Falta el identificador de conversación"
        );

        let own_address = self.profile_address().await?;
        let escaped = thread_id.replace('\'', "''");

        let query = vec![
            ("$select", MESSAGE_SELECT.to_owned()),
            ("$filter", format!("conversationId eq '{escaped}'")),
            ("$top", THREAD_LIMIT.to_string()),
        ];

        // Graph rechaza algunas combinaciones de $filter y $orderby.
        let mut messages = self
            .list_messages(query, THREAD_LIMIT, &own_address)
            .await?;

        messages.sort_by(|left, right| {
            left.received_at
                .cmp(&right.received_at)
                .then_with(|| left.id.cmp(&right.id))
        });

        Ok(messages)
    }

    async fn search(&self, query: &str, limit: u32) -> Result<Vec<EmailMessage>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let own_address = self.profile_address().await?;

        let escaped = query.replace('\\', "\\\\").replace('"', "\\\"");

        let params = vec![
            ("$select", MESSAGE_SELECT.to_owned()),
            ("$search", format!("\"{escaped}\"")),
            ("$top", (limit as usize).min(GRAPH_PAGE_LIMIT).to_string()),
        ];

        self.list_messages(params, limit as usize, &own_address)
            .await
    }

    async fn create_draft(&self, email: &OutgoingEmail) -> Result<()> {
        self.create_message_draft(email).await?;
        Ok(())
    }

    async fn send(&self, email: &OutgoingEmail) -> Result<()> {
        let draft_id = self.create_message_draft(email).await?;

        let url = self.endpoint(&["me", "messages", &draft_id, "send"])?;

        self.post(url, None).await?;

        Ok(())
    }
}

fn required_string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.trim().is_empty())
        .ok_or_else(|| anyhow!("Falta el campo {key} en la respuesta de Microsoft Graph"))
}

fn string_field<'a>(value: &'a Value, key: &str) -> &'a str {
    value.get(key).and_then(Value::as_str).unwrap_or_default()
}

fn page_items(page: &Value) -> Result<&[Value]> {
    page.get("value")
        .and_then(Value::as_array)
        .map(Vec::as_slice)
        .context("Microsoft Graph no devolvió una lista de mensajes válida")
}

fn optional_link<'a>(page: &'a Value, key: &str) -> Result<Option<&'a str>> {
    match page.get(key) {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(link)) if !link.trim().is_empty() => Ok(Some(link.as_str())),
        Some(_) => bail!("El enlace {key} de Microsoft Graph no es válido"),
    }
}

fn should_skip_message(value: &Value) -> bool {
    value.get("@removed").is_some()
        || value
            .get("isDraft")
            .and_then(Value::as_bool)
            .unwrap_or(false)
}

fn recipient_address(value: &Value) -> Option<&str> {
    value
        .pointer("/emailAddress/address")
        .and_then(Value::as_str)
        .map(str::trim)
        .filter(|address| !address.is_empty())
}

fn message_date(value: &Value) -> Result<DateTime<Utc>> {
    for key in ["receivedDateTime", "sentDateTime"] {
        let Some(raw) = value
            .get(key)
            .and_then(Value::as_str)
            .map(str::trim)
            .filter(|raw| !raw.is_empty())
        else {
            continue;
        };

        if let Ok(date) = DateTime::parse_from_rfc3339(raw) {
            return Ok(date.with_timezone(&Utc));
        }
    }

    bail!("El mensaje de Outlook no tiene una fecha válida")
}

fn is_bulk(value: &Value) -> bool {
    let Some(headers) = value
        .get("internetMessageHeaders")
        .and_then(Value::as_array)
    else {
        return false;
    };

    headers.iter().any(|header| {
        let name = string_field(header, "name").trim();
        let value = string_field(header, "value").trim();

        if name.eq_ignore_ascii_case("List-Unsubscribe") || name.eq_ignore_ascii_case("List-Id") {
            return true;
        }

        if name.eq_ignore_ascii_case("Precedence") {
            return ["bulk", "list", "junk"]
                .iter()
                .any(|candidate| value.eq_ignore_ascii_case(candidate));
        }

        if name.eq_ignore_ascii_case("Auto-Submitted") {
            let keyword = value.split(';').next().unwrap_or_default().trim();

            return !keyword.is_empty() && !keyword.eq_ignore_ascii_case("no");
        }

        false
    })
}

fn extract_body(value: &Value) -> String {
    let Some(body) = value.get("body") else {
        return String::new();
    };

    let content_type = string_field(body, "contentType").trim();
    let content = string_field(body, "content");

    if content_type.eq_ignore_ascii_case("html") {
        tidy(&html_to_text(content))
    } else {
        tidy(content)
    }
}

fn parse_message(value: &Value, own_address: &str, sent_folder: bool) -> Result<EmailMessage> {
    let id = required_string(value, "id")?.to_owned();

    let thread_id = string_field(value, "conversationId").to_owned();

    let from_name = value
        .pointer("/from/emailAddress/name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();

    let from_email = value
        .pointer("/from/emailAddress/address")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim()
        .to_owned();

    let reply_to = value
        .get("replyTo")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .find_map(recipient_address)
        .unwrap_or(&from_email)
        .to_owned();

    let to = value
        .get("toRecipients")
        .and_then(Value::as_array)
        .into_iter()
        .flatten()
        .filter_map(recipient_address)
        .map(str::to_owned)
        .collect();

    let from_me = sent_folder
        || (!own_address.trim().is_empty() && from_email.eq_ignore_ascii_case(own_address.trim()));

    Ok(EmailMessage {
        id,
        thread_id,
        from_name,
        from_email,
        reply_to,
        to,
        subject: string_field(value, "subject").to_owned(),
        body: extract_body(value),
        received_at: message_date(value)?,
        message_id_header: string_field(value, "internetMessageId").trim().to_owned(),
        from_me,
        bulk: is_bulk(value),
    })
}

fn validate_message_id(id: &str) -> Result<()> {
    ensure!(
        !id.trim().is_empty() && id != "." && id != ".." && !id.chars().any(char::is_control),
        "Identificador de mensaje de Outlook inválido"
    );

    Ok(())
}

fn validate_recipient(to: &str) -> Result<&str> {
    ensure!(
        !to.chars().any(|ch| ch == '\r' || ch == '\n'),
        "El destinatario contiene saltos de línea"
    );

    ensure!(
        !to.contains(',') && !to.contains(';'),
        "Se requiere una sola dirección de correo"
    );

    let address = to.trim();

    ensure!(!address.is_empty(), "Falta el destinatario");

    ensure!(
        !address.chars().any(|ch| {
            ch.is_control()
                || ch.is_whitespace()
                || matches!(ch, '<' | '>' | '"' | '(' | ')' | '\\')
        }),
        "Dirección de correo inválida"
    );

    let (local, domain) = address
        .split_once('@')
        .context("El destinatario debe contener @")?;

    ensure!(
        !local.is_empty()
            && !domain.is_empty()
            && !domain.contains('@')
            && !local.starts_with('.')
            && !local.ends_with('.')
            && !domain.starts_with('.')
            && !domain.ends_with('.')
            && !address.contains(".."),
        "Dirección de correo inválida"
    );

    Ok(address)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use axum::extract::{Path, Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use crate::oauth::FixedToken;

    type SharedState = Arc<Mutex<MockState>>;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Scenario {
        Normal,
        Pagination,
        Expired,
        InvalidSyncState,
        ForeignNextLink,
        ForeignDeltaLink,
        Thread,
        Search,
        Reply,
        SendFailure,
        DraftFailure,
        Unauthorized,
        AlwaysUnauthorized,
        RetryGet,
        RetryExhausted,
        FallbackAddress,
    }

    #[derive(Debug)]
    struct MockState {
        scenario: Scenario,
        base: String,
        profile_calls: usize,
        delta_calls: Vec<(String, BTreeMap<String, String>)>,
        list_calls: Vec<BTreeMap<String, String>>,
        create_calls: Vec<Value>,
        reply_calls: Vec<(String, Value)>,
        send_calls: Vec<String>,
        authorizations: Vec<String>,
        prefer_headers: Vec<String>,
        events: Vec<String>,
    }

    impl MockState {
        fn new(scenario: Scenario, base: String) -> Self {
            Self {
                scenario,
                base,
                profile_calls: 0,
                delta_calls: Vec::new(),
                list_calls: Vec::new(),
                create_calls: Vec::new(),
                reply_calls: Vec::new(),
                send_calls: Vec::new(),
                authorizations: Vec::new(),
                prefer_headers: Vec::new(),
                events: Vec::new(),
            }
        }

        fn record_headers(&mut self, headers: &HeaderMap) -> bool {
            let authorization = headers
                .get("authorization")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned();

            let prefer = headers
                .get("prefer")
                .and_then(|value| value.to_str().ok())
                .unwrap_or_default()
                .to_owned();

            let valid = authorization.starts_with("Bearer ") && prefer == GRAPH_PREFER;

            self.authorizations.push(authorization);
            self.prefer_headers.push(prefer);

            valid
        }
    }

    struct MockServer {
        base: String,
        state: SharedState,
        task: JoinHandle<()>,
    }

    impl MockServer {
        async fn start(scenario: Scenario) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();

            let base = format!("http://{address}/v1.0");

            let state = Arc::new(Mutex::new(MockState::new(scenario, base.clone())));

            let app = Router::new()
                .route("/v1.0/me", get(mock_profile))
                .route(
                    "/v1.0/me/mailFolders/{folder}/messages/delta",
                    get(mock_delta),
                )
                .route(
                    "/v1.0/me/messages",
                    get(mock_messages).post(mock_create_draft),
                )
                .route(
                    "/v1.0/me/messages/{id}/createReply",
                    post(mock_create_reply),
                )
                .route("/v1.0/me/messages/{id}/send", post(mock_send))
                .with_state(state.clone());

            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });

            Self { base, state, task }
        }

        fn outlook(&self) -> Outlook {
            Outlook::with_base(
                test_client(),
                Arc::new(FixedToken("token-prueba".to_owned())),
                self.base.clone(),
            )
        }

        fn cursor(&self, inbox: &str, sent: &str) -> String {
            json!({
                "inbox": format!(
                    "{}/me/mailFolders/inbox/messages/delta?$deltatoken={inbox}",
                    self.base
                ),
                "sent": format!(
                    "{}/me/mailFolders/sentitems/messages/delta?$deltatoken={sent}",
                    self.base
                )
            })
            .to_string()
        }
    }

    impl Drop for MockServer {
        fn drop(&mut self) {
            self.task.abort();
        }
    }

    fn test_client() -> Client {
        Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(10))
            .build()
            .unwrap()
    }

    #[derive(Debug, Default)]
    struct TokenStats {
        invalidations: usize,
        accesses: usize,
    }

    #[derive(Debug, Default)]
    struct RotatingToken {
        stats: Arc<Mutex<TokenStats>>,
    }

    #[async_trait]
    impl TokenSource for RotatingToken {
        async fn access_token(&self) -> Result<String> {
            let mut stats = self.stats.lock().unwrap();
            stats.accesses += 1;

            Ok(format!("token-{}", stats.invalidations))
        }

        async fn invalidate(&self) {
            self.stats.lock().unwrap().invalidations += 1;
        }
    }

    fn api_error(status: StatusCode, code: &str, message: &str) -> Response {
        (
            status,
            Json(json!({
                "error": {
                    "code": code,
                    "message": message
                }
            })),
        )
            .into_response()
    }

    fn invalid_headers() -> Response {
        api_error(
            StatusCode::BAD_REQUEST,
            "InvalidHeaders",
            "Faltan Authorization o Prefer",
        )
    }

    fn retry_error(status: StatusCode) -> Response {
        (
            status,
            [("Retry-After", "0")],
            Json(json!({
                "error": {
                    "code": "TemporaryError",
                    "message": "Servicio temporalmente ocupado"
                }
            })),
        )
            .into_response()
    }

    fn mock_email(id: &str, date: &str) -> Value {
        json!({
            "id": id,
            "conversationId": "conversation-1",
            "subject": format!("Asunto {id}"),
            "from": {
                "emailAddress": {
                    "name": "Nombre, Apellido",
                    "address": "remitente@example.com"
                }
            },
            "replyTo": [
                {
                    "emailAddress": {
                        "name": "Soporte",
                        "address": "soporte@example.com"
                    }
                }
            ],
            "toRecipients": [
                {
                    "emailAddress": {
                        "name": "Usuario",
                        "address": "usuario@example.com"
                    }
                },
                {
                    "emailAddress": {
                        "address": "otro@example.com"
                    }
                }
            ],
            "receivedDateTime": date,
            "sentDateTime": date,
            "internetMessageId": format!("<{id}@example.com>"),
            "body": {
                "contentType": "text",
                "content": format!("Mensaje {id} con tildes y 😊")
            },
            "isDraft": false,
            "internetMessageHeaders": []
        })
    }

    fn normal_email(id: &str) -> Value {
        mock_email(id, "2025-01-03T12:00:00Z")
    }

    fn draft_email(id: &str) -> Value {
        let mut value = normal_email(id);
        value["isDraft"] = json!(true);
        value
    }

    fn own_email(id: &str) -> Value {
        let mut value = normal_email(id);
        value["from"]["emailAddress"]["address"] = json!("USUARIO@example.com");
        value
    }

    fn outgoing() -> OutgoingEmail {
        OutgoingEmail {
            to: "destino@example.com".to_owned(),
            subject: "Prueba de envío".to_owned(),
            body: "Hola, mundo.\nSegunda línea con 😊.".to_owned(),
            reply_to: None,
        }
    }

    fn outgoing_reply() -> OutgoingEmail {
        OutgoingEmail {
            reply_to: Some(EmailMessage {
                id: "original/ABC+123==".to_owned(),
                thread_id: "conversation-1".to_owned(),
                from_email: "original@example.com".to_owned(),
                message_id_header: "<original@example.com>".to_owned(),
                ..EmailMessage::default()
            }),
            ..outgoing()
        }
    }

    async fn mock_profile(
        State(state): State<SharedState>,
        headers: HeaderMap,
        Query(query): Query<BTreeMap<String, String>>,
    ) -> Response {
        let mut state = state.lock().unwrap();

        if !state.record_headers(&headers) {
            return invalid_headers();
        }

        state.profile_calls += 1;
        state.events.push("profile".to_owned());

        if query.get("$select").map(String::as_str) != Some("mail,userPrincipalName") {
            return api_error(
                StatusCode::BAD_REQUEST,
                "InvalidSelect",
                "Selección de perfil incorrecta",
            );
        }

        match state.scenario {
            Scenario::Unauthorized if state.profile_calls == 1 => {
                return api_error(
                    StatusCode::UNAUTHORIZED,
                    "InvalidAuthenticationToken",
                    "Token caducado",
                );
            }
            Scenario::AlwaysUnauthorized => {
                return api_error(
                    StatusCode::UNAUTHORIZED,
                    "InvalidAuthenticationToken",
                    "Token inválido",
                );
            }
            Scenario::RetryGet if state.profile_calls == 1 => {
                return retry_error(StatusCode::TOO_MANY_REQUESTS);
            }
            Scenario::RetryGet if state.profile_calls == 2 => {
                return retry_error(StatusCode::SERVICE_UNAVAILABLE);
            }
            Scenario::RetryExhausted => {
                return retry_error(StatusCode::BAD_GATEWAY);
            }
            Scenario::FallbackAddress => {
                return Json(json!({
                    "mail": null,
                    "userPrincipalName": "principal@example.com"
                }))
                .into_response();
            }
            _ => {}
        }

        Json(json!({
            "mail": "usuario@example.com",
            "userPrincipalName": "principal@example.com"
        }))
        .into_response()
    }

    async fn mock_delta(
        State(state): State<SharedState>,
        Path(folder): Path<String>,
        headers: HeaderMap,
        Query(query): Query<BTreeMap<String, String>>,
    ) -> Response {
        let mut state = state.lock().unwrap();

        if !state.record_headers(&headers) {
            return invalid_headers();
        }

        state.delta_calls.push((folder.clone(), query.clone()));
        state.events.push(format!("delta:{folder}"));

        if folder != "inbox" && folder != "sentitems" {
            return api_error(
                StatusCode::NOT_FOUND,
                "FolderNotFound",
                "Carpeta desconocida",
            );
        }

        let base = state.base.clone();
        let scenario = state.scenario;

        let folder_url = format!("{base}/me/mailFolders/{folder}/messages/delta");

        let delta_token = query.get("$deltatoken").map(String::as_str);
        let skip_token = query.get("$skiptoken").map(String::as_str);

        if let Some(token) = delta_token {
            if query.len() != 1 {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "UnexpectedParameters",
                    "Se modificó el enlace delta",
                );
            }

            if token == "expired" {
                return match scenario {
                    Scenario::Expired => api_error(
                        StatusCode::GONE,
                        "SyncStateNotFound",
                        "El cursor ha caducado",
                    ),
                    Scenario::InvalidSyncState => api_error(
                        StatusCode::BAD_REQUEST,
                        "ErrorInvalidSyncStateData",
                        "Estado de sincronización inválido",
                    ),
                    _ => api_error(
                        StatusCode::BAD_REQUEST,
                        "UnexpectedToken",
                        "Token inesperado",
                    ),
                };
            }

            let items = match (folder.as_str(), token) {
                ("inbox", "inbox-v1") => vec![normal_email("incremental")],
                ("sentitems", "sent-v1") => vec![],
                _ => {
                    return api_error(
                        StatusCode::BAD_REQUEST,
                        "UnexpectedToken",
                        "Cursor incremental inesperado",
                    );
                }
            };

            let next_token = if folder == "inbox" {
                "inbox-v2"
            } else {
                "sent-v2"
            };

            return Json(json!({
                "value": items,
                "@odata.deltaLink": format!(
                    "{folder_url}?$deltatoken={next_token}"
                )
            }))
            .into_response();
        }

        if let Some(token) = skip_token {
            if query.len() != 1 || token != "pagina-2" || folder != "inbox" {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "InvalidPage",
                    "Paginación delta incorrecta",
                );
            }

            let mut html = normal_email("html");

            html["body"] = json!({
                "contentType": "html",
                "content": "<p>Texto HTML válido</p>"
            });

            html["internetMessageHeaders"] = json!([
                {
                    "name": "List-Unsubscribe",
                    "value": "<mailto:baja@example.com>"
                }
            ]);

            return Json(json!({
                "value": [
                    normal_email("first"),
                    html,
                    own_email("own"),
                    {
                        "id": "removed",
                        "@removed": { "reason": "deleted" }
                    }
                ],
                "@odata.deltaLink": format!(
                    "{folder_url}?$deltatoken=inbox-v1"
                )
            }))
            .into_response();
        }

        if query.get("$select").map(String::as_str) != Some(MESSAGE_SELECT) {
            return api_error(
                StatusCode::BAD_REQUEST,
                "InvalidSelect",
                "Selección delta incorrecta",
            );
        }

        let Some(filter) = query.get("$filter") else {
            return api_error(
                StatusCode::BAD_REQUEST,
                "MissingFilter",
                "Falta el filtro temporal",
            );
        };

        let Some(since) = filter.strip_prefix("receivedDateTime ge ") else {
            return api_error(
                StatusCode::BAD_REQUEST,
                "InvalidFilter",
                "Filtro temporal incorrecto",
            );
        };

        let Ok(parsed) = DateTime::parse_from_rfc3339(since) else {
            return api_error(
                StatusCode::BAD_REQUEST,
                "InvalidDate",
                "Fecha delta inválida",
            );
        };

        let expected = Utc::now() - chrono::Duration::days(3);

        if !since.ends_with('Z')
            || parsed
                .with_timezone(&Utc)
                .signed_duration_since(expected)
                .num_seconds()
                .abs()
                > 60
        {
            return api_error(
                StatusCode::BAD_REQUEST,
                "InvalidDate",
                "La fecha delta debe corresponder a hace tres días",
            );
        }

        if folder == "inbox" {
            match scenario {
                Scenario::ForeignNextLink => {
                    return Json(json!({
                        "value": [],
                        "@odata.nextLink": "https://otro.example.com/robar-token"
                    }))
                    .into_response();
                }
                Scenario::ForeignDeltaLink => {
                    return Json(json!({
                        "value": [],
                        "@odata.deltaLink": "https://otro.example.com/cursor"
                    }))
                    .into_response();
                }
                Scenario::Pagination => {
                    let mut first = normal_email("first");

                    first
                        .as_object_mut()
                        .unwrap()
                        .remove("internetMessageHeaders");

                    return Json(json!({
                        "value": [
                            first,
                            draft_email("draft"),
                            normal_email("shared")
                        ],
                        "@odata.nextLink": format!(
                            "{folder_url}?$skiptoken=pagina-2"
                        )
                    }))
                    .into_response();
                }
                _ => {
                    return Json(json!({
                        "value": [normal_email("initial")],
                        "@odata.deltaLink": format!(
                            "{folder_url}?$deltatoken=inbox-v1"
                        )
                    }))
                    .into_response();
                }
            }
        }

        let items = if scenario == Scenario::Pagination {
            vec![
                normal_email("sent"),
                normal_email("shared"),
                draft_email("draft-sent"),
            ]
        } else {
            Vec::new()
        };

        Json(json!({
            "value": items,
            "@odata.deltaLink": format!(
                "{folder_url}?$deltatoken=sent-v1"
            )
        }))
        .into_response()
    }

    async fn mock_messages(
        State(state): State<SharedState>,
        headers: HeaderMap,
        Query(query): Query<BTreeMap<String, String>>,
    ) -> Response {
        let mut state = state.lock().unwrap();

        if !state.record_headers(&headers) {
            return invalid_headers();
        }

        state.list_calls.push(query.clone());
        state.events.push("messages".to_owned());

        if query.contains_key("$orderby") {
            return api_error(
                StatusCode::BAD_REQUEST,
                "InefficientFilter",
                "No se admite $orderby",
            );
        }

        if let Some(token) = query.get("$skiptoken") {
            if token != "thread-page-2" || query.len() != 1 {
                return api_error(
                    StatusCode::BAD_REQUEST,
                    "InvalidPage",
                    "Página de conversación incorrecta",
                );
            }

            return Json(json!({
                "value": [
                    mock_email("middle", "2025-01-02T12:00:00Z"),
                    mock_email("oldest", "2025-01-01T12:00:00Z"),
                    draft_email("draft-2")
                ]
            }))
            .into_response();
        }

        if query.get("$select").map(String::as_str) != Some(MESSAGE_SELECT) {
            return api_error(
                StatusCode::BAD_REQUEST,
                "InvalidSelect",
                "Selección de mensajes incorrecta",
            );
        }

        match state.scenario {
            Scenario::Thread => {
                if query.get("$filter").map(String::as_str)
                    != Some("conversationId eq 'conv''especial'")
                    || query.get("$top").map(String::as_str) != Some("100")
                {
                    return api_error(
                        StatusCode::BAD_REQUEST,
                        "InvalidFilter",
                        "Filtro de conversación incorrecto",
                    );
                }

                let next = format!("{}/me/messages?$skiptoken=thread-page-2", state.base);

                Json(json!({
                    "value": [
                        mock_email("newest", "2025-01-03T12:00:00Z"),
                        draft_email("draft"),
                        mock_email("middle", "2025-01-02T12:00:00Z")
                    ],
                    "@odata.nextLink": next
                }))
                .into_response()
            }
            Scenario::Search => {
                if query.get("$search").map(String::as_str) != Some(r#""hola \"mundo\" \\ prueba""#)
                    || query.get("$top").map(String::as_str) != Some("2")
                {
                    return api_error(
                        StatusCode::BAD_REQUEST,
                        "InvalidSearch",
                        "Expresión de búsqueda incorrecta",
                    );
                }

                Json(json!({
                    "value": [
                        draft_email("draft"),
                        normal_email("result-1"),
                        own_email("result-2"),
                        normal_email("result-3")
                    ]
                }))
                .into_response()
            }
            _ => Json(json!({ "value": [] })).into_response(),
        }
    }

    async fn mock_create_draft(
        State(state): State<SharedState>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Response {
        let mut state = state.lock().unwrap();

        if !state.record_headers(&headers) {
            return invalid_headers();
        }

        state.create_calls.push(body);
        state.events.push("create".to_owned());

        if state.scenario == Scenario::DraftFailure {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "DraftFailure",
                "Error al crear el borrador",
            );
        }

        (
            StatusCode::CREATED,
            Json(json!({
                "id": "draft/ABC+123=="
            })),
        )
            .into_response()
    }

    async fn mock_create_reply(
        State(state): State<SharedState>,
        Path(id): Path<String>,
        headers: HeaderMap,
        Json(body): Json<Value>,
    ) -> Response {
        let mut state = state.lock().unwrap();

        if !state.record_headers(&headers) {
            return invalid_headers();
        }

        state.reply_calls.push((id, body));
        state.events.push("createReply".to_owned());

        (
            StatusCode::CREATED,
            Json(json!({
                "id": "reply/DEF+456=="
            })),
        )
            .into_response()
    }

    async fn mock_send(
        State(state): State<SharedState>,
        Path(id): Path<String>,
        headers: HeaderMap,
        body: axum::body::Bytes,
    ) -> Response {
        let mut state = state.lock().unwrap();

        if !state.record_headers(&headers) {
            return invalid_headers();
        }

        state.send_calls.push(id);
        state.events.push("send".to_owned());

        if !body.is_empty() {
            return api_error(
                StatusCode::BAD_REQUEST,
                "UnexpectedBody",
                "El envío debe realizarse sin cuerpo",
            );
        }

        if state.scenario == Scenario::SendFailure {
            return api_error(
                StatusCode::INTERNAL_SERVER_ERROR,
                "SendFailure",
                "Error interno al enviar",
            );
        }

        StatusCode::ACCEPTED.into_response()
    }

    #[tokio::test]
    async fn delta_paginates_deduplicates_and_preserves_cursor() {
        let server = MockServer::start(Scenario::Pagination).await;
        let outlook = server.outlook();

        let batch = outlook.sync(None).await.unwrap();

        let ids: Vec<&str> = batch
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect();

        assert_eq!(ids, vec!["first", "shared", "html", "own", "sent"]);

        let first = &batch.messages[0];

        assert_eq!(first.thread_id, "conversation-1");
        assert_eq!(first.from_name, "Nombre, Apellido");
        assert_eq!(first.from_email, "remitente@example.com");
        assert_eq!(first.reply_to, "soporte@example.com");
        assert_eq!(
            first.to,
            vec![
                "usuario@example.com".to_owned(),
                "otro@example.com".to_owned()
            ]
        );
        assert_eq!(first.subject, "Asunto first");
        assert_eq!(first.body, "Mensaje first con tildes y 😊");
        assert_eq!(first.message_id_header, "<first@example.com>");
        assert!(!first.from_me);
        assert!(!first.bulk);

        assert!(batch.messages[1].from_me);
        assert!(batch.messages[2].bulk);
        assert_eq!(
            batch.messages[2].body,
            tidy(&html_to_text("<p>Texto HTML válido</p>"))
        );
        assert!(batch.messages[3].from_me);
        assert!(batch.messages[4].from_me);

        let cursor = batch.cursor.as_deref().unwrap();

        let actual: Value = serde_json::from_str(cursor).unwrap();
        let expected: Value = serde_json::from_str(&server.cursor("inbox-v1", "sent-v1")).unwrap();

        assert_eq!(actual, expected);

        {
            let state = server.state.lock().unwrap();

            assert_eq!(state.profile_calls, 1);
            assert_eq!(state.delta_calls.len(), 3);
            assert_eq!(state.delta_calls[0].0, "inbox");
            assert_eq!(state.delta_calls[1].0, "inbox");
            assert_eq!(state.delta_calls[2].0, "sentitems");

            assert_eq!(
                state.delta_calls[1].1.get("$skiptoken").map(String::as_str),
                Some("pagina-2")
            );

            assert!(state
                .prefer_headers
                .iter()
                .all(|header| header == GRAPH_PREFER));
        }

        let incremental = outlook.sync(Some(cursor)).await.unwrap();

        assert_eq!(incremental.messages.len(), 1);
        assert_eq!(incremental.messages[0].id, "incremental");

        let next: Value = serde_json::from_str(incremental.cursor.as_deref().unwrap()).unwrap();

        let expected: Value = serde_json::from_str(&server.cursor("inbox-v2", "sent-v2")).unwrap();

        assert_eq!(next, expected);

        let state = server.state.lock().unwrap();

        assert_eq!(state.profile_calls, 2);
        assert_eq!(state.delta_calls.len(), 5);
        assert_eq!(
            state.delta_calls[3]
                .1
                .get("$deltatoken")
                .map(String::as_str),
            Some("inbox-v1")
        );
        assert_eq!(
            state.delta_calls[4]
                .1
                .get("$deltatoken")
                .map(String::as_str),
            Some("sent-v1")
        );
    }

    #[tokio::test]
    async fn gone_restarts_both_folders() {
        let server = MockServer::start(Scenario::Expired).await;
        let outlook = server.outlook();

        let cursor = server.cursor("expired", "sent-v1");

        let batch = outlook.sync(Some(&cursor)).await.unwrap();

        assert_eq!(batch.messages.len(), 1);
        assert_eq!(batch.messages[0].id, "initial");

        let actual: Value = serde_json::from_str(batch.cursor.as_deref().unwrap()).unwrap();

        let expected: Value = serde_json::from_str(&server.cursor("inbox-v1", "sent-v1")).unwrap();

        assert_eq!(actual, expected);

        let state = server.state.lock().unwrap();

        assert_eq!(state.profile_calls, 1);
        assert_eq!(state.delta_calls.len(), 3);
        assert_eq!(state.delta_calls[0].0, "inbox");
        assert_eq!(
            state.delta_calls[0]
                .1
                .get("$deltatoken")
                .map(String::as_str),
            Some("expired")
        );
        assert_eq!(state.delta_calls[1].0, "inbox");
        assert!(state.delta_calls[1].1.contains_key("$filter"));
        assert_eq!(state.delta_calls[2].0, "sentitems");
        assert!(state.delta_calls[2].1.contains_key("$filter"));
    }

    #[tokio::test]
    async fn bad_request_with_sync_state_code_restarts_delta() {
        let server = MockServer::start(Scenario::InvalidSyncState).await;
        let outlook = server.outlook();

        let cursor = server.cursor("expired", "sent-v1");

        let batch = outlook.sync(Some(&cursor)).await.unwrap();

        assert_eq!(batch.messages.len(), 1);
        assert_eq!(batch.messages[0].id, "initial");

        let state = server.state.lock().unwrap();

        assert_eq!(state.delta_calls.len(), 3);
        assert!(state.delta_calls[1].1.contains_key("$filter"));
        assert!(state.delta_calls[2].1.contains_key("$filter"));
    }

    #[tokio::test]
    async fn invalid_json_cursor_starts_initial_sync() {
        let server = MockServer::start(Scenario::Normal).await;
        let outlook = server.outlook();

        for cursor in [
            "esto no es json",
            "{",
            "{}",
            "null",
            r#"{"inbox":"incompleto"}"#,
            r#"{"inbox":null,"sent":false}"#,
        ] {
            let batch = outlook.sync(Some(cursor)).await.unwrap();

            assert_eq!(batch.messages.len(), 1);
            assert_eq!(batch.messages[0].id, "initial");
            assert!(batch.cursor.is_some());
        }

        let state = server.state.lock().unwrap();

        assert_eq!(state.delta_calls.len(), 12);
        assert!(state
            .delta_calls
            .iter()
            .all(|(_, query)| query.contains_key("$filter")));
    }

    #[tokio::test]
    async fn foreign_next_link_is_rejected() {
        let server = MockServer::start(Scenario::ForeignNextLink).await;
        let outlook = server.outlook();

        let error = outlook.sync(None).await.unwrap_err();

        assert!(error.to_string().contains("otro origen"));

        let state = server.state.lock().unwrap();

        assert_eq!(state.profile_calls, 1);
        assert_eq!(state.delta_calls.len(), 1);
    }

    #[tokio::test]
    async fn foreign_delta_link_is_rejected_before_saving_cursor() {
        let server = MockServer::start(Scenario::ForeignDeltaLink).await;
        let outlook = server.outlook();

        let error = outlook.sync(None).await.unwrap_err();

        assert!(error.to_string().contains("otro origen"));

        let state = server.state.lock().unwrap();

        assert_eq!(state.delta_calls.len(), 1);
    }

    #[tokio::test]
    async fn foreign_cursor_cannot_receive_the_token() {
        let server = MockServer::start(Scenario::Normal).await;
        let foreign = MockServer::start(Scenario::Normal).await;

        let outlook = server.outlook();

        let cursor = json!({
            "inbox": format!(
                "{}/me/mailFolders/inbox/messages/delta?$deltatoken=inbox-v1",
                foreign.base
            ),
            "sent": format!(
                "{}/me/mailFolders/sentitems/messages/delta?$deltatoken=sent-v1",
                server.base
            )
        })
        .to_string();

        let error = outlook.sync(Some(&cursor)).await.unwrap_err();

        assert!(error.to_string().contains("otro origen"));

        let foreign_state = foreign.state.lock().unwrap();

        assert!(foreign_state.authorizations.is_empty());
        assert!(foreign_state.delta_calls.is_empty());

        let state = server.state.lock().unwrap();

        assert!(state.delta_calls.is_empty());
        assert_eq!(state.profile_calls, 0);
    }

    #[tokio::test]
    async fn reply_creates_and_sends_exactly_once() {
        let server = MockServer::start(Scenario::Reply).await;
        let outlook = server.outlook();
        let email = outgoing_reply();

        outlook.send(&email).await.unwrap();

        let state = server.state.lock().unwrap();

        assert_eq!(state.reply_calls.len(), 1);
        assert!(state.create_calls.is_empty());
        assert_eq!(state.send_calls.len(), 1);

        assert_eq!(state.events.as_slice(), ["createReply", "send"]);

        let (original_id, body) = &state.reply_calls[0];

        assert_eq!(original_id, "original/ABC+123==");
        assert_eq!(state.send_calls[0], "reply/DEF+456==");

        assert_eq!(
            body,
            &json!({
                "message": {
                    "toRecipients": [
                        {
                            "emailAddress": {
                                "address": "destino@example.com"
                            }
                        }
                    ]
                },
                "comment": email.body
            })
        );

        assert!(state
            .prefer_headers
            .iter()
            .all(|header| header == GRAPH_PREFER));
    }

    #[tokio::test]
    async fn reply_draft_is_created_without_sending() {
        let server = MockServer::start(Scenario::Reply).await;
        let outlook = server.outlook();

        outlook.create_draft(&outgoing_reply()).await.unwrap();

        let state = server.state.lock().unwrap();

        assert_eq!(state.reply_calls.len(), 1);
        assert!(state.create_calls.is_empty());
        assert!(state.send_calls.is_empty());
        assert_eq!(state.events.as_slice(), ["createReply"]);
    }

    #[tokio::test]
    async fn new_message_creates_text_draft_and_sends_it() {
        let server = MockServer::start(Scenario::Normal).await;
        let outlook = server.outlook();
        let email = outgoing();

        outlook.send(&email).await.unwrap();

        let state = server.state.lock().unwrap();

        assert_eq!(state.create_calls.len(), 1);
        assert!(state.reply_calls.is_empty());
        assert_eq!(state.send_calls.len(), 1);
        assert_eq!(state.send_calls[0], "draft/ABC+123==");
        assert_eq!(state.events.as_slice(), ["create", "send"]);

        assert_eq!(
            state.create_calls[0],
            json!({
                "subject": email.subject,
                "body": {
                    "contentType": "Text",
                    "content": email.body
                },
                "toRecipients": [
                    {
                        "emailAddress": {
                            "address": email.to
                        }
                    }
                ]
            })
        );
    }

    #[tokio::test]
    async fn send_failure_does_not_repeat_any_post() {
        let server = MockServer::start(Scenario::SendFailure).await;
        let outlook = server.outlook();

        let error = outlook.send(&outgoing_reply()).await.unwrap_err();

        assert!(error.to_string().contains("Error interno al enviar"));

        let api = error.downcast_ref::<ApiError>().unwrap();

        assert_eq!(api.status, StatusCode::INTERNAL_SERVER_ERROR);
        assert_eq!(api.code, "SendFailure");

        let state = server.state.lock().unwrap();

        assert_eq!(state.reply_calls.len(), 1);
        assert_eq!(state.send_calls.len(), 1);
        assert_eq!(state.events.as_slice(), ["createReply", "send"]);
    }

    #[tokio::test]
    async fn draft_failure_is_not_retried() {
        let server = MockServer::start(Scenario::DraftFailure).await;
        let outlook = server.outlook();

        let error = outlook.send(&outgoing()).await.unwrap_err();

        assert!(error.to_string().contains("Error al crear el borrador"));

        let state = server.state.lock().unwrap();

        assert_eq!(state.create_calls.len(), 1);
        assert!(state.send_calls.is_empty());
    }

    #[tokio::test]
    async fn thread_is_sorted_oldest_first_and_excludes_drafts() {
        let server = MockServer::start(Scenario::Thread).await;
        let outlook = server.outlook();

        let messages = outlook.thread("conv'especial").await.unwrap();

        let ids: Vec<&str> = messages.iter().map(|message| message.id.as_str()).collect();

        assert_eq!(ids, vec!["oldest", "middle", "newest"]);

        assert!(messages[0].received_at < messages[1].received_at);
        assert!(messages[1].received_at < messages[2].received_at);

        let state = server.state.lock().unwrap();

        assert_eq!(state.list_calls.len(), 2);

        assert_eq!(
            state.list_calls[0].get("$filter").map(String::as_str),
            Some("conversationId eq 'conv''especial'")
        );

        assert!(state
            .list_calls
            .iter()
            .all(|query| !query.contains_key("$orderby")));
    }

    #[tokio::test]
    async fn search_escapes_quotes_and_backslashes() {
        let server = MockServer::start(Scenario::Search).await;
        let outlook = server.outlook();

        let empty = outlook.search("cualquier consulta", 0).await.unwrap();

        assert!(empty.is_empty());

        {
            let state = server.state.lock().unwrap();

            assert_eq!(state.profile_calls, 0);
            assert!(state.list_calls.is_empty());
        }

        let messages = outlook.search(r#"hola "mundo" \ prueba"#, 2).await.unwrap();

        assert_eq!(messages.len(), 2);
        assert_eq!(messages[0].id, "result-1");
        assert_eq!(messages[1].id, "result-2");
        assert!(messages[1].from_me);

        let state = server.state.lock().unwrap();

        assert_eq!(state.list_calls.len(), 1);
        assert!(!state.list_calls[0].contains_key("$orderby"));

        assert_eq!(
            state.list_calls[0].get("$search").map(String::as_str),
            Some(r#""hola \"mundo\" \\ prueba""#)
        );
    }

    #[tokio::test]
    async fn address_uses_principal_name_when_mail_is_missing() {
        let server = MockServer::start(Scenario::FallbackAddress).await;
        let outlook = server.outlook();

        assert_eq!(outlook.address().await.unwrap(), "principal@example.com");
    }

    #[tokio::test]
    async fn unauthorized_invalidates_and_retries_once() {
        let server = MockServer::start(Scenario::Unauthorized).await;
        let tokens = Arc::new(RotatingToken::default());

        let outlook = Outlook::with_base(test_client(), tokens.clone(), server.base.clone());

        let address = outlook.address().await.unwrap();

        assert_eq!(address, "usuario@example.com");

        let stats = tokens.stats.lock().unwrap();

        assert_eq!(stats.invalidations, 1);
        assert_eq!(stats.accesses, 2);

        let state = server.state.lock().unwrap();

        assert_eq!(state.profile_calls, 2);

        assert_eq!(
            state.authorizations.as_slice(),
            ["Bearer token-0", "Bearer token-1"]
        );

        assert!(state
            .prefer_headers
            .iter()
            .all(|header| header == GRAPH_PREFER));
    }

    #[tokio::test]
    async fn repeated_unauthorized_stops_after_one_retry() {
        let server = MockServer::start(Scenario::AlwaysUnauthorized).await;
        let tokens = Arc::new(RotatingToken::default());

        let outlook = Outlook::with_base(test_client(), tokens.clone(), server.base.clone());

        let error = outlook.address().await.unwrap_err();

        assert!(error.to_string().contains("Token inválido"));

        let stats = tokens.stats.lock().unwrap();

        assert_eq!(stats.invalidations, 1);
        assert_eq!(stats.accesses, 2);

        let state = server.state.lock().unwrap();

        assert_eq!(state.profile_calls, 2);
    }

    #[tokio::test]
    async fn get_retries_temporary_errors_using_retry_after() {
        let server = MockServer::start(Scenario::RetryGet).await;
        let outlook = server.outlook();

        assert_eq!(outlook.address().await.unwrap(), "usuario@example.com");

        let state = server.state.lock().unwrap();

        assert_eq!(state.profile_calls, 3);
    }

    #[tokio::test]
    async fn get_stops_after_three_attempts() {
        let server = MockServer::start(Scenario::RetryExhausted).await;
        let outlook = server.outlook();

        let error = outlook.address().await.unwrap_err();

        assert!(error.to_string().contains("Servicio temporalmente ocupado"));

        let state = server.state.lock().unwrap();

        assert_eq!(state.profile_calls, 3);
    }

    #[tokio::test]
    async fn invalid_recipients_are_rejected_before_network_access() {
        let server = MockServer::start(Scenario::Normal).await;
        let outlook = server.outlook();

        for address in [
            "",
            "invalido",
            "@example.com",
            "usuario@",
            "usuario@@example.com",
            "a@example.com,b@example.com",
            "a@example.com; b@example.com",
            "a@example.com\r\nBcc: espia@example.com",
            "a@example.com\nCc: espia@example.com",
            "a@example.com\r",
            "Nombre <a@example.com>",
            "a b@example.com",
        ] {
            let mut email = outgoing();
            email.to = address.to_owned();

            assert!(outlook.create_draft(&email).await.is_err());
            assert!(outlook.send(&email).await.is_err());

            email.reply_to = Some(EmailMessage {
                id: "original".to_owned(),
                ..EmailMessage::default()
            });

            assert!(outlook.create_draft(&email).await.is_err());
            assert!(outlook.send(&email).await.is_err());
        }

        let state = server.state.lock().unwrap();

        assert!(state.create_calls.is_empty());
        assert!(state.reply_calls.is_empty());
        assert!(state.send_calls.is_empty());
        assert!(state.authorizations.is_empty());
    }

    #[test]
    fn bulk_detection_accepts_supported_headers() {
        for (name, value) in [
            ("List-Unsubscribe", "<mailto:baja@example.com>"),
            ("list-id", "lista.example.com"),
            ("Precedence", "bulk"),
            ("PRECEDENCE", "LIST"),
            ("Precedence", "Junk"),
            ("Auto-Submitted", "auto-replied"),
            (
                "Auto-Submitted",
                "auto-generated; owner-email=user@example.com",
            ),
        ] {
            let mut message = normal_email("bulk");

            message["internetMessageHeaders"] = json!([
                {
                    "name": name,
                    "value": value
                }
            ]);

            let parsed = parse_message(&message, "usuario@example.com", false).unwrap();

            assert!(parsed.bulk, "{name}: {value}");
        }
    }

    #[test]
    fn bulk_detection_handles_missing_headers_and_auto_submitted_no() {
        let mut message = normal_email("normal");

        message
            .as_object_mut()
            .unwrap()
            .remove("internetMessageHeaders");

        assert!(!is_bulk(&message));

        message["internetMessageHeaders"] = json!([
            {
                "name": "Auto-Submitted",
                "value": "No"
            },
            {
                "name": "Precedence",
                "value": "normal"
            }
        ]);

        assert!(!is_bulk(&message));
    }

    #[test]
    fn sent_date_is_used_when_received_date_is_missing() {
        let mut message = normal_email("sent");

        message["receivedDateTime"] = Value::Null;
        message["sentDateTime"] = json!("2025-01-03T15:00:00+03:00");

        let parsed = parse_message(&message, "usuario@example.com", true).unwrap();

        assert!(parsed.from_me);

        assert_eq!(
            parsed
                .received_at
                .to_rfc3339_opts(SecondsFormat::Secs, true),
            "2025-01-03T12:00:00Z"
        );
    }

    #[test]
    fn body_is_converted_and_truncated() {
        let mut message = normal_email("long");

        let text = "á😊".repeat(crate::email::MAX_BODY_CHARS);

        message["body"] = json!({
            "contentType": "Text",
            "content": text
        });

        let body = extract_body(&message);

        assert_eq!(body, tidy(&text));
        assert!(body.chars().count() <= crate::email::MAX_BODY_CHARS);

        message["body"] = json!({
            "contentType": "HTML",
            "content": "<p>Hola <strong>mundo</strong></p>"
        });

        assert_eq!(
            extract_body(&message),
            tidy(&html_to_text("<p>Hola <strong>mundo</strong></p>"))
        );
    }

    #[test]
    fn retry_after_is_capped_at_thirty_seconds() {
        use reqwest::header::HeaderValue;

        let large = HeaderValue::from_static("600");
        let small = HeaderValue::from_static("7");
        let zero = HeaderValue::from_static("0");
        let invalid = HeaderValue::from_static("invalido");

        assert_eq!(retry_after(Some(&large)), Some(Duration::from_secs(30)));

        assert_eq!(retry_after(Some(&small)), Some(Duration::from_secs(7)));

        assert_eq!(retry_after(Some(&zero)), Some(Duration::ZERO));

        assert_eq!(retry_after(Some(&invalid)), None);
        assert_eq!(retry_after(None), None);
    }

    #[test]
    fn message_ids_are_encoded_as_single_path_segments() {
        let outlook = Outlook::with_base(
            test_client(),
            Arc::new(FixedToken("token-prueba".to_owned())),
            "https://graph.microsoft.com/v1.0".to_owned(),
        );

        let url = outlook
            .endpoint(&["me", "messages", "ABC/DEF?x=1#fragment%20", "createReply"])
            .unwrap();

        assert_eq!(
            url.path(),
            "/v1.0/me/messages/ABC%2FDEF%3Fx=1%23fragment%2520/createReply"
        );

        assert!(url.query().is_none());
        assert!(url.fragment().is_none());

        assert!(outlook.endpoint(&["me", "messages", "..", "send"]).is_err());

        assert!(outlook.endpoint(&["me", "messages", ".", "send"]).is_err());
    }

    #[test]
    fn origin_validation_checks_scheme_host_and_port() {
        let outlook = Outlook::with_base(
            test_client(),
            Arc::new(FixedToken("token-prueba".to_owned())),
            "https://graph.microsoft.com/v1.0".to_owned(),
        );

        assert!(outlook
            .checked_link("https://graph.microsoft.com/v1.0/me/messages?$skiptoken=abc")
            .is_ok());

        assert!(outlook
            .checked_link("https://graph.microsoft.com:443/v1.0/me/messages")
            .is_ok());

        for link in [
            "http://graph.microsoft.com/v1.0/me/messages",
            "https://graph.microsoft.com:8443/v1.0/me/messages",
            "https://graph.microsoft.com.example.com/v1.0/me/messages",
            "https://otro.example.com/v1.0/me/messages",
            "https://usuario@graph.microsoft.com/v1.0/me/messages",
            "https://graph.microsoft.com/v1.0/me/messages#fragmento",
            "/v1.0/me/messages",
            "//otro.example.com/me/messages",
            "file:///tmp/mensajes",
        ] {
            assert!(outlook.checked_link(link).is_err(), "{link}");
        }
    }
}

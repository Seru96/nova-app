use std::collections::{HashMap, HashSet};
use std::sync::Arc;
use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use async_trait::async_trait;
use base64::engine::general_purpose::{STANDARD, URL_SAFE, URL_SAFE_NO_PAD};
use base64::Engine;
use chrono::{DateTime, Utc};
use futures_util::{stream, StreamExt, TryStreamExt};
use reqwest::{Client, Method, StatusCode};
use serde_json::{json, Value};

use crate::email::{html_to_text, tidy, EmailMessage, EmailProvider, OutgoingEmail, SyncBatch};
use crate::oauth::TokenSource;
use crate::protocol::EmailProviderKind;

const GMAIL_BASE: &str = "https://gmail.googleapis.com/gmail/v1/users/me";
const INITIAL_QUERY: &str = "newer_than:3d -in:chats -in:drafts";
const INITIAL_LIMIT: usize = 200;
const DOWNLOAD_CONCURRENCY: usize = 8;
const MAX_GET_ATTEMPTS: u32 = 3;
const MAX_SUBJECT_BYTES: usize = 45;

pub struct Gmail {
    http: Client,
    tokens: Arc<dyn TokenSource>,
    base: String,
}

#[derive(Debug)]
struct ApiError {
    status: StatusCode,
    message: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Gmail API ({}): {}", self.status, self.message)
    }
}

impl std::error::Error for ApiError {}

fn has_status(error: &anyhow::Error, status: StatusCode) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| error.status == status)
}

impl Gmail {
    pub fn new(http: Client, tokens: Arc<dyn TokenSource>) -> Self {
        Self::with_base(http, tokens, GMAIL_BASE.to_owned())
    }

    pub fn with_base(http: Client, tokens: Arc<dyn TokenSource>, base: String) -> Self {
        Self {
            http,
            tokens,
            base: base.trim_end_matches('/').to_owned(),
        }
    }

    async fn request(
        &self,
        method: Method,
        path: &str,
        query: &[(&str, String)],
        body: Option<&Value>,
    ) -> Result<Value> {
        let url = format!("{}{}", self.base, path);
        let mut refreshed = false;
        let mut get_attempt = 1u32;

        loop {
            let token = self
                .tokens
                .access_token()
                .await
                .context("No se pudo obtener el token de Gmail")?;

            let mut request = self
                .http
                .request(method.clone(), &url)
                .bearer_auth(token)
                .query(query);

            if let Some(body) = body {
                request = request.json(body);
            }

            let response = request
                .send()
                .await
                .with_context(|| format!("Error de conexión con Gmail en {path}"))?;

            let status = response.status();

            if status == StatusCode::UNAUTHORIZED && !refreshed {
                refreshed = true;
                drop(response);
                self.tokens.invalidate().await;
                continue;
            }

            // Los POST pueden tener efectos aunque el servidor devuelva un error.
            if method == Method::GET
                && (status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error())
                && get_attempt < MAX_GET_ATTEMPTS
            {
                let delay = Duration::from_millis(250 * (1u64 << (get_attempt - 1)));
                get_attempt += 1;
                drop(response);
                tokio::time::sleep(delay).await;
                continue;
            }

            let bytes = response
                .bytes()
                .await
                .context("No se pudo leer la respuesta de Gmail")?;

            if !status.is_success() {
                let payload = serde_json::from_slice::<Value>(&bytes).ok();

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

                return Err(ApiError { status, message }.into());
            }

            if bytes.iter().all(|byte| byte.is_ascii_whitespace()) {
                return Ok(Value::Null);
            }

            return serde_json::from_slice(&bytes)
                .with_context(|| format!("Respuesta JSON inválida de Gmail en {path}"));
        }
    }

    async fn get(&self, path: &str, query: &[(&str, String)]) -> Result<Value> {
        self.request(Method::GET, path, query, None).await
    }

    async fn post(&self, path: &str, body: &Value) -> Result<Value> {
        self.request(Method::POST, path, &[], Some(body)).await
    }

    async fn profile(&self) -> Result<Value> {
        self.get("/profile", &[]).await
    }

    async fn list_ids(&self, query: &str, limit: usize) -> Result<Vec<String>> {
        if limit == 0 {
            return Ok(Vec::new());
        }

        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        let mut seen_tokens = HashSet::new();
        let mut page_token: Option<String> = None;

        loop {
            let remaining = limit - ids.len();

            let mut params = vec![
                ("q", query.to_owned()),
                ("maxResults", remaining.min(500).to_string()),
            ];

            if let Some(token) = page_token.as_ref() {
                params.push(("pageToken", token.clone()));
            }

            let page = self.get("/messages", &params).await?;

            for message in json_array(&page, "messages")? {
                let id = required_string(message, "id")?;

                if seen.insert(id.to_owned()) {
                    ids.push(id.to_owned());

                    if ids.len() == limit {
                        return Ok(ids);
                    }
                }
            }

            match next_page_token(&page, &mut seen_tokens)? {
                Some(token) => page_token = Some(token),
                None => break,
            }
        }

        Ok(ids)
    }

    async fn history_ids(&self, cursor: &str) -> Result<(Vec<String>, String)> {
        let mut ids = Vec::new();
        let mut seen = HashSet::new();
        let mut seen_tokens = HashSet::new();
        let mut page_token: Option<String> = None;

        loop {
            let mut params = vec![
                ("startHistoryId", cursor.to_owned()),
                ("historyTypes", "messageAdded".to_owned()),
                ("maxResults", "500".to_owned()),
            ];

            if let Some(token) = page_token.as_ref() {
                params.push(("pageToken", token.clone()));
            }

            let page = self.get("/history", &params).await?;

            for record in json_array(&page, "history")? {
                for added in json_array(record, "messagesAdded")? {
                    let message = added
                        .get("message")
                        .context("Falta message en messagesAdded de Gmail")?;

                    let id = required_string(message, "id")?;

                    if seen.insert(id.to_owned()) {
                        ids.push(id.to_owned());
                    }
                }
            }

            match next_page_token(&page, &mut seen_tokens)? {
                Some(token) => page_token = Some(token),
                None => {
                    let history_id = required_string(&page, "historyId")?;
                    return Ok((ids, history_id.to_owned()));
                }
            }
        }
    }

    async fn download_message(&self, id: &str) -> Result<Option<EmailMessage>> {
        validate_resource_id(id)?;

        let path = format!("/messages/{id}");
        let params = [("format", "full".to_owned())];

        let value = match self.get(&path, &params).await {
            Ok(value) => value,
            Err(error) if has_status(&error, StatusCode::NOT_FOUND) => {
                // El mensaje se borró entre el listado y la descarga.
                return Ok(None);
            }
            Err(error) => return Err(error),
        };

        // Un mensaje malformado no debe bloquear la sincronización para siempre.
        Ok(parse_message(&value).unwrap_or_else(|error| {
            tracing::warn!(%error, id, "mensaje de Gmail ilegible");
            None
        }))
    }

    async fn download_messages(&self, ids: Vec<String>) -> Result<Vec<EmailMessage>> {
        // Conserva el orden del listado con ocho descargas simultáneas.
        let messages: Vec<Option<EmailMessage>> = stream::iter(ids)
            .map(|id| async move { self.download_message(&id).await })
            .buffered(DOWNLOAD_CONCURRENCY)
            .try_collect()
            .await?;

        Ok(messages.into_iter().flatten().collect())
    }

    async fn initial_sync(&self) -> Result<SyncBatch> {
        // El cursor se obtiene antes del listado para no perder mensajes nuevos.
        let profile = self.profile().await?;
        let cursor = required_string(&profile, "historyId")?.to_owned();

        let ids = self.list_ids(INITIAL_QUERY, INITIAL_LIMIT).await?;
        let messages = self.download_messages(ids).await?;

        Ok(SyncBatch {
            messages,
            cursor: Some(cursor),
        })
    }

    async fn incremental_sync(&self, cursor: &str) -> Result<SyncBatch> {
        let (ids, next_cursor) = match self.history_ids(cursor).await {
            Ok(result) => result,
            Err(error) if has_status(&error, StatusCode::NOT_FOUND) => {
                // Gmail ya no conserva este historial.
                return self.initial_sync().await;
            }
            Err(error) => return Err(error),
        };

        let messages = self.download_messages(ids).await?;

        Ok(SyncBatch {
            messages,
            cursor: Some(next_cursor),
        })
    }
}

#[async_trait]
impl EmailProvider for Gmail {
    fn kind(&self) -> EmailProviderKind {
        EmailProviderKind::Gmail
    }

    async fn address(&self) -> Result<String> {
        let profile = self.profile().await?;
        Ok(required_string(&profile, "emailAddress")?.to_owned())
    }

    async fn sync(&self, cursor: Option<&str>) -> Result<SyncBatch> {
        match cursor.map(str::trim).filter(|cursor| !cursor.is_empty()) {
            Some(cursor) => self.incremental_sync(cursor).await,
            None => self.initial_sync().await,
        }
    }

    async fn thread(&self, thread_id: &str) -> Result<Vec<EmailMessage>> {
        validate_resource_id(thread_id)?;

        let path = format!("/threads/{thread_id}");
        let thread = self.get(&path, &[("format", "full".to_owned())]).await?;

        let mut messages = Vec::new();

        for value in json_array(&thread, "messages")? {
            if let Some(message) = parse_message(value)? {
                messages.push(message);
            }
        }

        Ok(messages)
    }

    async fn search(&self, query: &str, limit: u32) -> Result<Vec<EmailMessage>> {
        let ids = self.list_ids(query, limit as usize).await?;
        self.download_messages(ids).await
    }

    async fn create_draft(&self, email: &OutgoingEmail) -> Result<()> {
        let message = outgoing_message(email)?;
        self.post("/drafts", &json!({ "message": message })).await?;
        Ok(())
    }

    async fn send(&self, email: &OutgoingEmail) -> Result<()> {
        let message = outgoing_message(email)?;
        self.post("/messages/send", &message).await?;
        Ok(())
    }
}

fn required_string<'a>(value: &'a Value, key: &str) -> Result<&'a str> {
    value
        .get(key)
        .and_then(Value::as_str)
        .filter(|text| !text.is_empty())
        .ok_or_else(|| anyhow!("Falta el campo {key} en la respuesta de Gmail"))
}

fn json_array<'a>(value: &'a Value, key: &str) -> Result<&'a [Value]> {
    match value.get(key) {
        None | Some(Value::Null) => Ok(&[]),
        Some(Value::Array(items)) => Ok(items.as_slice()),
        Some(_) => bail!("El campo {key} de Gmail no es una lista"),
    }
}

fn next_page_token(page: &Value, seen_tokens: &mut HashSet<String>) -> Result<Option<String>> {
    match page.get("nextPageToken") {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(token)) if token.is_empty() => Ok(None),
        Some(Value::String(token)) => {
            ensure!(
                seen_tokens.insert(token.clone()),
                "Gmail devolvió un token de paginación repetido"
            );

            Ok(Some(token.clone()))
        }
        Some(_) => bail!("Token de paginación inválido de Gmail"),
    }
}

fn validate_resource_id(id: &str) -> Result<()> {
    ensure!(
        !id.is_empty()
            && id
                .bytes()
                .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_')),
        "Identificador de Gmail inválido"
    );

    Ok(())
}

fn parse_message(value: &Value) -> Result<Option<EmailMessage>> {
    let labels: HashSet<&str> = json_array(value, "labelIds")?
        .iter()
        .filter_map(Value::as_str)
        .collect();

    if ["DRAFT", "SPAM", "TRASH", "CHAT"]
        .iter()
        .any(|label| labels.contains(*label))
    {
        return Ok(None);
    }

    let id = required_string(value, "id")?.to_owned();

    let thread_id = value
        .get("threadId")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .to_owned();

    let internal_date = value
        .get("internalDate")
        .context("Falta internalDate en el mensaje de Gmail")?;

    let millis = match internal_date {
        Value::String(text) => text
            .parse::<i64>()
            .context("internalDate de Gmail no es un número válido")?,
        Value::Number(number) => number
            .as_i64()
            .context("internalDate de Gmail está fuera de rango")?,
        _ => bail!("Formato de internalDate inválido"),
    };

    let received_at = DateTime::<Utc>::from_timestamp_millis(millis)
        .context("Fecha del mensaje de Gmail fuera de rango")?;

    let payload = value.get("payload").unwrap_or(&Value::Null);
    let headers = collect_headers(payload)?;

    let (from_name, from_email) = parse_address_list(first_header(&headers, "from"))
        .into_iter()
        .next()
        .unwrap_or_default();

    let reply_to = parse_address_list(first_header(&headers, "reply-to"))
        .into_iter()
        .next()
        .map(|(_, address)| address)
        .unwrap_or_else(|| from_email.clone());

    let to = headers
        .get("to")
        .into_iter()
        .flatten()
        .flat_map(|header| parse_address_list(header))
        .map(|(_, address)| address)
        .collect();

    let subject = first_header(&headers, "subject").to_owned();
    let message_id_header = first_header(&headers, "message-id").to_owned();

    let bulk = labels.contains("CATEGORY_PROMOTIONS")
        || headers.contains_key("list-unsubscribe")
        || headers
            .get("precedence")
            .into_iter()
            .flatten()
            .any(|value| {
                let value = value.trim();
                value.eq_ignore_ascii_case("bulk") || value.eq_ignore_ascii_case("list")
            });

    let body = extract_body(payload)?;

    Ok(Some(EmailMessage {
        id,
        thread_id,
        from_name,
        from_email,
        reply_to,
        to,
        subject,
        body,
        received_at,
        message_id_header,
        from_me: labels.contains("SENT"),
        bulk,
    }))
}

fn collect_headers(payload: &Value) -> Result<HashMap<String, Vec<&str>>> {
    let mut headers: HashMap<String, Vec<&str>> = HashMap::new();

    for header in json_array(payload, "headers")? {
        let Some(name) = header.get("name").and_then(Value::as_str) else {
            continue;
        };

        let Some(value) = header.get("value").and_then(Value::as_str) else {
            continue;
        };

        headers
            .entry(name.trim().to_ascii_lowercase())
            .or_default()
            .push(value.trim());
    }

    Ok(headers)
}

fn first_header<'a>(headers: &HashMap<String, Vec<&'a str>>, name: &str) -> &'a str {
    headers
        .get(name)
        .and_then(|values| values.first())
        .copied()
        .unwrap_or_default()
}

fn split_addresses(input: &str) -> Vec<&str> {
    let mut items = Vec::new();
    let mut start = 0;
    let mut quoted = false;
    let mut escaped = false;
    let mut angle_depth = 0usize;
    let mut comment_depth = 0usize;

    for (index, ch) in input.char_indices() {
        if escaped {
            escaped = false;
            continue;
        }

        if ch == '\\' && (quoted || comment_depth > 0) {
            escaped = true;
            continue;
        }

        if comment_depth > 0 {
            match ch {
                '(' => comment_depth += 1,
                ')' => comment_depth -= 1,
                _ => {}
            }
            continue;
        }

        if ch == '"' {
            quoted = !quoted;
            continue;
        }

        if quoted {
            continue;
        }

        match ch {
            '(' => comment_depth += 1,
            '<' => angle_depth += 1,
            '>' => angle_depth = angle_depth.saturating_sub(1),
            ',' if angle_depth == 0 => {
                items.push(input[start..index].trim());
                start = index + ch.len_utf8();
            }
            _ => {}
        }
    }

    items.push(input[start..].trim());
    items
}

fn unquote_name(name: &str) -> String {
    let name = name.trim();

    let Some(inner) = name
        .strip_prefix('"')
        .and_then(|name| name.strip_suffix('"'))
    else {
        return name.to_owned();
    };

    let mut result = String::new();
    let mut escaped = false;

    for ch in inner.chars() {
        if escaped {
            result.push(ch);
            escaped = false;
        } else if ch == '\\' {
            escaped = true;
        } else {
            result.push(ch);
        }
    }

    if escaped {
        result.push('\\');
    }

    result
}

fn parse_address(input: &str) -> (String, String) {
    let input = input.trim();

    if let Some(open) = input.rfind('<') {
        if let Some(close) = input[open + 1..].find('>') {
            let name = unquote_name(&input[..open]);
            let address = input[open + 1..open + 1 + close].trim();

            return (name, address.to_owned());
        }
    }

    if input.ends_with(')') {
        if let Some(open) = input.rfind('(') {
            let address = input[..open].trim();

            if address.contains('@') {
                let name = input[open + 1..input.len() - 1].trim();
                return (name.to_owned(), address.to_owned());
            }
        }
    }

    (String::new(), input.to_owned())
}

fn parse_address_list(input: &str) -> Vec<(String, String)> {
    split_addresses(input)
        .into_iter()
        .filter(|item| !item.is_empty())
        .map(parse_address)
        .filter(|(_, address)| !address.is_empty())
        .collect()
}

fn decode_gmail_data(data: &str) -> Result<Vec<u8>> {
    let cleaned: String = data
        .chars()
        .filter(|ch| !ch.is_ascii_whitespace())
        .collect();

    URL_SAFE_NO_PAD
        .decode(cleaned.as_bytes())
        .or_else(|_| URL_SAFE.decode(cleaned.as_bytes()))
        .context("Contenido base64 URL-safe inválido en Gmail")
}

fn extract_body(payload: &Value) -> Result<String> {
    let mut plain_parts = Vec::new();
    let mut html_parts = Vec::new();
    let mut pending = vec![payload];

    while let Some(part) = pending.pop() {
        let filename = part
            .get("filename")
            .and_then(Value::as_str)
            .unwrap_or_default();

        if !filename.is_empty() {
            continue;
        }

        let is_attachment = json_array(part, "headers")?.iter().any(|header| {
            let name = header
                .get("name")
                .and_then(Value::as_str)
                .unwrap_or_default();

            let value = header
                .get("value")
                .and_then(Value::as_str)
                .unwrap_or_default();

            name.eq_ignore_ascii_case("content-disposition")
                && value
                    .split(';')
                    .next()
                    .unwrap_or_default()
                    .trim()
                    .eq_ignore_ascii_case("attachment")
        });

        if is_attachment {
            continue;
        }

        // La pila conserva el orden original de las partes MIME.
        for child in json_array(part, "parts")?.iter().rev() {
            pending.push(child);
        }

        let mime = part
            .get("mimeType")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .split(';')
            .next()
            .unwrap_or_default()
            .trim();

        let Some(data) = part.pointer("/body/data").and_then(Value::as_str) else {
            continue;
        };

        if data.is_empty() {
            continue;
        }

        if mime.eq_ignore_ascii_case("text/plain") {
            plain_parts.push(data);
        } else if mime.eq_ignore_ascii_case("text/html") {
            html_parts.push(data);
        }
    }

    for (parts, is_html) in [(plain_parts, false), (html_parts, true)] {
        let mut fragments = Vec::new();

        for data in parts {
            let bytes = decode_gmail_data(data)?;
            let decoded = String::from_utf8_lossy(&bytes);

            let text = if is_html {
                html_to_text(&decoded)
            } else {
                decoded.into_owned()
            };

            if !text.trim().is_empty() {
                fragments.push(text);
            }
        }

        if !fragments.is_empty() {
            let body = tidy(&fragments.join("\n\n"));

            if !body.is_empty() {
                return Ok(body);
            }
        }
    }

    Ok(String::new())
}

fn validate_header_value(value: &str, name: &str) -> Result<()> {
    ensure!(
        !value.chars().any(|ch| ch == '\r' || ch == '\n'),
        "La cabecera {name} contiene saltos de línea"
    );

    ensure!(
        !value.chars().any(|ch| ch.is_control() && ch != '\t'),
        "La cabecera {name} contiene caracteres de control"
    );

    Ok(())
}

fn validate_recipients(to: &str) -> Result<()> {
    validate_header_value(to, "To")?;
    ensure!(!to.trim().is_empty(), "Falta el destinatario");

    for item in split_addresses(to) {
        ensure!(!item.is_empty(), "Hay un destinatario vacío");

        if item.contains('<') || item.contains('>') {
            let open = item.rfind('<').context("Destinatario inválido")?;
            let close = item.rfind('>').context("Destinatario inválido")?;

            ensure!(
                open < close && item[close + 1..].trim().is_empty(),
                "Destinatario inválido"
            );
        }

        let (_, address) = parse_address(item);

        let (local, domain) = address
            .rsplit_once('@')
            .context("El destinatario debe contener @")?;

        ensure!(
            !local.is_empty()
                && !domain.is_empty()
                && !local.contains('@')
                && !address.chars().any(|ch| {
                    ch.is_whitespace() || matches!(ch, '<' | '>' | ',' | ';' | '\r' | '\n')
                }),
            "Dirección de correo inválida"
        );
    }

    Ok(())
}

fn encode_subject(subject: &str) -> String {
    // 45 bytes producen 60 caracteres base64 y 12 de envoltura.
    let mut words = Vec::new();
    let mut chunk = String::new();

    for ch in subject.chars() {
        if chunk.len() + ch.len_utf8() > MAX_SUBJECT_BYTES {
            words.push(format!("=?UTF-8?B?{}?=", STANDARD.encode(chunk.as_bytes())));
            chunk.clear();
        }

        chunk.push(ch);
    }

    if !chunk.is_empty() {
        words.push(format!("=?UTF-8?B?{}?=", STANDARD.encode(chunk.as_bytes())));
    }

    words.join("\r\n ")
}

fn normalize_crlf(text: &str) -> String {
    text.replace("\r\n", "\n")
        .replace('\r', "\n")
        .replace('\n', "\r\n")
}

fn encode_body(body: &str) -> String {
    let normalized = normalize_crlf(body);
    let encoded = STANDARD.encode(normalized.as_bytes());
    let mut folded = String::with_capacity(encoded.len() + encoded.len() / 76 * 2);

    for chunk in encoded.as_bytes().chunks(76) {
        // El alfabeto base64 siempre es ASCII.
        for &byte in chunk {
            folded.push(char::from(byte));
        }

        folded.push_str("\r\n");
    }

    folded
}

fn build_rfc2822(email: &OutgoingEmail) -> Result<String> {
    validate_recipients(&email.to)?;

    if let Some(reply) = email.reply_to.as_ref() {
        validate_header_value(&reply.message_id_header, "Message-ID")?;
    }

    let mut raw = String::new();

    raw.push_str("To: ");
    raw.push_str(email.to.trim());
    raw.push_str("\r\n");

    raw.push_str("Date: ");
    raw.push_str(&Utc::now().to_rfc2822());
    raw.push_str("\r\n");

    raw.push_str("Subject:");

    let subject = encode_subject(&email.subject);

    if !subject.is_empty() {
        let first_word_len = subject.split("\r\n").next().unwrap_or_default().len();

        if "Subject: ".len() + first_word_len > 78 {
            raw.push_str("\r\n ");
        } else {
            raw.push(' ');
        }

        raw.push_str(&subject);
    }

    raw.push_str("\r\n");

    if let Some(reply) = email.reply_to.as_ref() {
        let message_id = reply.message_id_header.trim();

        if !message_id.is_empty() {
            raw.push_str("In-Reply-To: ");
            raw.push_str(message_id);
            raw.push_str("\r\n");

            raw.push_str("References: ");
            raw.push_str(message_id);
            raw.push_str("\r\n");
        }
    }

    raw.push_str("MIME-Version: 1.0\r\n");
    raw.push_str("Content-Type: text/plain; charset=UTF-8\r\n");
    raw.push_str("Content-Transfer-Encoding: base64\r\n");
    raw.push_str("\r\n");
    raw.push_str(&encode_body(&email.body));

    Ok(raw)
}

fn outgoing_message(email: &OutgoingEmail) -> Result<Value> {
    let raw = build_rfc2822(email)?;

    let mut message = json!({
        "raw": URL_SAFE_NO_PAD.encode(raw.as_bytes())
    });

    if let Some(reply) = email.reply_to.as_ref() {
        let thread_id = reply.thread_id.trim();

        if !thread_id.is_empty() {
            message["threadId"] = Value::String(thread_id.to_owned());
        }
    }

    Ok(message)
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::BTreeMap;
    use std::sync::atomic::{AtomicUsize, Ordering};
    use std::sync::Mutex;

    use axum::extract::{Path, Query, State};
    use axum::http::{HeaderMap, StatusCode};
    use axum::response::{IntoResponse, Response};
    use axum::routing::{get, post};
    use axum::{Json, Router};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    use crate::oauth::FixedToken;

    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    enum Scenario {
        Incremental,
        Expired,
        Deleted,
        Unauthorized,
        AlwaysUnauthorized,
        SendFailure,
        RetryGet,
        RetryExhausted,
        InitialLimit,
        Normal,
    }

    #[derive(Debug)]
    struct MockState {
        scenario: Scenario,
        profile_calls: AtomicUsize,
        history_calls: AtomicUsize,
        list_calls: AtomicUsize,
        send_calls: AtomicUsize,
        draft_calls: AtomicUsize,
        message_calls: Mutex<Vec<String>>,
        events: Mutex<Vec<String>>,
        sent: Mutex<Vec<Value>>,
        drafts: Mutex<Vec<Value>>,
        authorizations: Mutex<Vec<String>>,
    }

    impl MockState {
        fn new(scenario: Scenario) -> Self {
            Self {
                scenario,
                profile_calls: AtomicUsize::new(0),
                history_calls: AtomicUsize::new(0),
                list_calls: AtomicUsize::new(0),
                send_calls: AtomicUsize::new(0),
                draft_calls: AtomicUsize::new(0),
                message_calls: Mutex::new(Vec::new()),
                events: Mutex::new(Vec::new()),
                sent: Mutex::new(Vec::new()),
                drafts: Mutex::new(Vec::new()),
                authorizations: Mutex::new(Vec::new()),
            }
        }

        fn event(&self, event: &str) {
            self.events.lock().unwrap().push(event.to_owned());
        }
    }

    struct MockServer {
        base: String,
        state: Arc<MockState>,
        task: JoinHandle<()>,
    }

    impl MockServer {
        async fn start(scenario: Scenario) -> Self {
            let state = Arc::new(MockState::new(scenario));

            let app = Router::new()
                .route("/profile", get(mock_profile))
                .route("/history", get(mock_history))
                .route("/messages", get(mock_list))
                .route("/messages/send", post(mock_send))
                .route("/messages/{id}", get(mock_message))
                .route("/threads/{id}", get(mock_thread))
                .route("/drafts", post(mock_draft))
                .with_state(state.clone());

            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            let address = listener.local_addr().unwrap();

            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });

            Self {
                base: format!("http://{address}"),
                state,
                task,
            }
        }

        fn gmail(&self) -> Gmail {
            Gmail::with_base(
                test_client(),
                Arc::new(FixedToken("token-prueba".to_owned())),
                self.base.clone(),
            )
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

    #[derive(Default)]
    struct RotatingToken {
        invalidations: AtomicUsize,
        accesses: AtomicUsize,
    }

    #[async_trait]
    impl TokenSource for RotatingToken {
        async fn access_token(&self) -> Result<String> {
            self.accesses.fetch_add(1, Ordering::SeqCst);

            let version = self.invalidations.load(Ordering::SeqCst);
            Ok(format!("token-{version}"))
        }

        async fn invalidate(&self) {
            self.invalidations.fetch_add(1, Ordering::SeqCst);
        }
    }

    fn api_error(status: StatusCode, message: &str) -> Response {
        (
            status,
            Json(json!({
                "error": {
                    "code": status.as_u16(),
                    "message": message
                }
            })),
        )
            .into_response()
    }

    fn mock_email(id: &str) -> Value {
        let labels = match id {
            "draft" => vec!["DRAFT"],
            "spam" => vec!["SPAM"],
            "trash" => vec!["TRASH"],
            "chat" => vec!["CHAT"],
            "sent" => vec!["SENT"],
            "promo" => vec!["CATEGORY_PROMOTIONS"],
            _ => vec!["INBOX"],
        };

        json!({
            "id": id,
            "threadId": "thread-1",
            "internalDate": "1700000000123",
            "labelIds": labels,
            "payload": {
                "mimeType": "multipart/mixed",
                "headers": [
                    {
                        "name": "From",
                        "value": "\"Nombre, Apellido\" <a@b.com>"
                    },
                    {
                        "name": "To",
                        "value": "\"Pérez, Ana\" <ana@example.com>, otro@example.com"
                    },
                    {
                        "name": "Reply-To",
                        "value": "\"Soporte, Equipo\" <soporte@example.com>"
                    },
                    {
                        "name": "Subject",
                        "value": format!("Asunto {id}")
                    },
                    {
                        "name": "Message-ID",
                        "value": format!("<{id}@example.com>")
                    }
                ],
                "parts": [
                    {
                        "mimeType": "text/plain",
                        "filename": "adjunto.txt",
                        "body": {
                            "data": URL_SAFE.encode("Texto del adjunto")
                        }
                    },
                    {
                        "mimeType": "multipart/alternative",
                        "parts": [
                            {
                                "mimeType": "text/html",
                                "body": {
                                    "data": URL_SAFE.encode("<p>Versión HTML</p>")
                                }
                            },
                            {
                                "mimeType": "text/plain",
                                "body": {
                                    "data": URL_SAFE_NO_PAD.encode(
                                        format!("Mensaje {id} con tildes y 😊")
                                    )
                                }
                            }
                        ]
                    }
                ]
            }
        })
    }

    async fn mock_profile(State(state): State<Arc<MockState>>, headers: HeaderMap) -> Response {
        state.event("profile");

        let call = state.profile_calls.fetch_add(1, Ordering::SeqCst);

        let authorization = headers
            .get("authorization")
            .and_then(|value| value.to_str().ok())
            .unwrap_or_default()
            .to_owned();

        state
            .authorizations
            .lock()
            .unwrap()
            .push(authorization.clone());

        match state.scenario {
            Scenario::Unauthorized if authorization != "Bearer token-1" => {
                return api_error(StatusCode::UNAUTHORIZED, "Token caducado");
            }
            Scenario::AlwaysUnauthorized => {
                return api_error(StatusCode::UNAUTHORIZED, "Token inválido");
            }
            Scenario::RetryGet if call == 0 => {
                return api_error(StatusCode::TOO_MANY_REQUESTS, "Demasiadas peticiones");
            }
            Scenario::RetryGet if call == 1 => {
                return api_error(StatusCode::SERVICE_UNAVAILABLE, "Servicio ocupado");
            }
            Scenario::RetryExhausted => {
                return api_error(StatusCode::BAD_GATEWAY, "Fallo persistente");
            }
            _ => {}
        }

        Json(json!({
            "emailAddress": "usuario@example.com",
            "historyId": "900"
        }))
        .into_response()
    }

    async fn mock_history(
        State(state): State<Arc<MockState>>,
        Query(query): Query<BTreeMap<String, String>>,
    ) -> Response {
        state.event("history");
        state.history_calls.fetch_add(1, Ordering::SeqCst);

        if query.get("historyTypes").map(String::as_str) != Some("messageAdded") {
            return api_error(StatusCode::BAD_REQUEST, "historyTypes incorrecto");
        }

        if query.get("startHistoryId").map(String::as_str) != Some("100") {
            return api_error(StatusCode::BAD_REQUEST, "startHistoryId incorrecto");
        }

        match state.scenario {
            Scenario::Expired => api_error(StatusCode::NOT_FOUND, "Historial caducado"),
            Scenario::Incremental => match query.get("pageToken").map(String::as_str) {
                None => Json(json!({
                    "historyId": "150",
                    "nextPageToken": "historial-2",
                    "history": [
                        {
                            "id": "101",
                            "messagesAdded": [
                                { "message": { "id": "a" } },
                                { "message": { "id": "b" } }
                            ]
                        },
                        {
                            "id": "102",
                            "messagesAdded": [
                                { "message": { "id": "a" } }
                            ]
                        }
                    ]
                }))
                .into_response(),
                Some("historial-2") => Json(json!({
                    "historyId": "200",
                    "history": [
                        {
                            "id": "151",
                            "messagesAdded": [
                                { "message": { "id": "b" } },
                                { "message": { "id": "sent" } },
                                { "message": { "id": "draft" } },
                                { "message": { "id": "spam" } },
                                { "message": { "id": "trash" } },
                                { "message": { "id": "chat" } },
                                { "message": { "id": "promo" } }
                            ]
                        }
                    ]
                }))
                .into_response(),
                _ => api_error(StatusCode::BAD_REQUEST, "Página de historial inválida"),
            },
            Scenario::Deleted => Json(json!({
                "historyId": "300",
                "history": [
                    {
                        "messagesAdded": [
                            { "message": { "id": "deleted" } },
                            { "message": { "id": "alive" } }
                        ]
                    }
                ]
            }))
            .into_response(),
            _ => Json(json!({ "historyId": "400" })).into_response(),
        }
    }

    async fn mock_list(
        State(state): State<Arc<MockState>>,
        Query(query): Query<BTreeMap<String, String>>,
    ) -> Response {
        state.event("messages");
        state.list_calls.fetch_add(1, Ordering::SeqCst);

        let q = query.get("q").map(String::as_str).unwrap_or_default();

        if q != INITIAL_QUERY && q != "from:ana@example.com" {
            return api_error(StatusCode::BAD_REQUEST, "Consulta incorrecta");
        }

        let max_results = query
            .get("maxResults")
            .and_then(|value| value.parse::<usize>().ok())
            .unwrap_or_default();

        if max_results == 0 || max_results > 500 {
            return api_error(StatusCode::BAD_REQUEST, "maxResults incorrecto");
        }

        if state.scenario == Scenario::InitialLimit {
            let offset = match query.get("pageToken").map(String::as_str) {
                None => 0,
                Some("pagina-2") => 120,
                _ => return api_error(StatusCode::BAD_REQUEST, "Página inesperada"),
            };

            let expected = if offset == 0 { 200 } else { 80 };

            if max_results != expected {
                return api_error(StatusCode::BAD_REQUEST, "Límite inicial incorrecto");
            }

            let messages: Vec<Value> = (offset..offset + max_results.min(120))
                .map(|index| json!({ "id": format!("m{index}") }))
                .collect();

            return Json(json!({
                "messages": messages,
                "nextPageToken": if offset == 0 { "pagina-2" } else { "pagina-3" }
            }))
            .into_response();
        }

        match query.get("pageToken").map(String::as_str) {
            None => Json(json!({
                "messages": [
                    { "id": "first" }
                ],
                "nextPageToken": "pagina-2"
            }))
            .into_response(),
            Some("pagina-2") => Json(json!({
                "messages": [
                    { "id": "second" }
                ]
            }))
            .into_response(),
            _ => api_error(StatusCode::BAD_REQUEST, "Página inesperada"),
        }
    }

    async fn mock_message(
        State(state): State<Arc<MockState>>,
        Path(id): Path<String>,
        Query(query): Query<BTreeMap<String, String>>,
    ) -> Response {
        state.message_calls.lock().unwrap().push(id.clone());

        if query.get("format").map(String::as_str) != Some("full") {
            return api_error(StatusCode::BAD_REQUEST, "Se requiere format=full");
        }

        if id == "deleted" {
            return api_error(StatusCode::NOT_FOUND, "Mensaje eliminado");
        }

        Json(mock_email(&id)).into_response()
    }

    async fn mock_thread(
        Path(id): Path<String>,
        Query(query): Query<BTreeMap<String, String>>,
    ) -> Response {
        if id != "thread-1" || query.get("format").map(String::as_str) != Some("full") {
            return api_error(StatusCode::BAD_REQUEST, "Hilo incorrecto");
        }

        Json(json!({
            "id": id,
            "messages": [
                mock_email("first"),
                mock_email("draft"),
                mock_email("sent")
            ]
        }))
        .into_response()
    }

    async fn mock_send(State(state): State<Arc<MockState>>, Json(body): Json<Value>) -> Response {
        state.send_calls.fetch_add(1, Ordering::SeqCst);
        state.sent.lock().unwrap().push(body);

        if state.scenario == Scenario::SendFailure {
            return api_error(StatusCode::INTERNAL_SERVER_ERROR, "Error interno al enviar");
        }

        Json(json!({ "id": "enviado" })).into_response()
    }

    async fn mock_draft(State(state): State<Arc<MockState>>, Json(body): Json<Value>) -> Response {
        state.draft_calls.fetch_add(1, Ordering::SeqCst);
        state.drafts.lock().unwrap().push(body);

        Json(json!({ "id": "borrador" })).into_response()
    }

    fn outgoing() -> OutgoingEmail {
        OutgoingEmail {
            to: "destino@example.com".to_owned(),
            subject: "Prueba de envío".to_owned(),
            body: "Hola, mundo.\nSegunda línea.".to_owned(),
            reply_to: None,
        }
    }

    fn decode_raw(message: &Value) -> String {
        let encoded = message["raw"].as_str().unwrap();
        let bytes = URL_SAFE_NO_PAD.decode(encoded).unwrap();
        String::from_utf8(bytes).unwrap()
    }

    #[tokio::test]
    async fn incremental_sync_paginates_deduplicates_and_filters() {
        let server = MockServer::start(Scenario::Incremental).await;
        let gmail = server.gmail();

        let batch = gmail.sync(Some("100")).await.unwrap();

        assert_eq!(batch.cursor.as_deref(), Some("200"));
        assert_eq!(server.state.history_calls.load(Ordering::SeqCst), 2);
        assert_eq!(server.state.profile_calls.load(Ordering::SeqCst), 0);
        assert_eq!(server.state.list_calls.load(Ordering::SeqCst), 0);

        let ids: Vec<&str> = batch
            .messages
            .iter()
            .map(|message| message.id.as_str())
            .collect();

        assert_eq!(ids, vec!["a", "b", "sent", "promo"]);

        let calls = server.state.message_calls.lock().unwrap();

        assert_eq!(calls.len(), 8);
        assert_eq!(calls.iter().filter(|id| id.as_str() == "a").count(), 1);
        assert_eq!(calls.iter().filter(|id| id.as_str() == "b").count(), 1);

        let first = &batch.messages[0];

        assert_eq!(first.from_name, "Nombre, Apellido");
        assert_eq!(first.from_email, "a@b.com");
        assert_eq!(first.reply_to, "soporte@example.com");
        assert_eq!(
            first.to,
            vec!["ana@example.com".to_owned(), "otro@example.com".to_owned()]
        );
        assert_eq!(first.subject, "Asunto a");
        assert_eq!(first.body, "Mensaje a con tildes y 😊");
        assert_eq!(first.message_id_header, "<a@example.com>");
        assert_eq!(first.received_at.timestamp_millis(), 1_700_000_000_123);
        assert!(!first.from_me);
        assert!(!first.bulk);
        assert!(batch.messages[2].from_me);
        assert!(batch.messages[3].bulk);
    }

    #[tokio::test]
    async fn expired_cursor_runs_initial_sync_in_order() {
        let server = MockServer::start(Scenario::Expired).await;
        let gmail = server.gmail();

        let batch = gmail.sync(Some("100")).await.unwrap();

        assert_eq!(batch.cursor.as_deref(), Some("900"));
        assert_eq!(batch.messages.len(), 2);
        assert_eq!(batch.messages[0].id, "first");
        assert_eq!(batch.messages[1].id, "second");

        assert_eq!(server.state.history_calls.load(Ordering::SeqCst), 1);
        assert_eq!(server.state.profile_calls.load(Ordering::SeqCst), 1);
        assert_eq!(server.state.list_calls.load(Ordering::SeqCst), 2);

        let events = server.state.events.lock().unwrap();

        assert_eq!(
            events.as_slice(),
            ["history", "profile", "messages", "messages"]
        );
    }

    #[tokio::test]
    async fn initial_sync_never_downloads_more_than_200_messages() {
        let server = MockServer::start(Scenario::InitialLimit).await;
        let gmail = server.gmail();

        let batch = gmail.sync(None).await.unwrap();

        assert_eq!(batch.cursor.as_deref(), Some("900"));
        assert_eq!(batch.messages.len(), 200);
        assert_eq!(batch.messages.first().unwrap().id, "m0");
        assert_eq!(batch.messages.last().unwrap().id, "m199");
        assert_eq!(server.state.list_calls.load(Ordering::SeqCst), 2);
        assert_eq!(server.state.message_calls.lock().unwrap().len(), 200);

        let events = server.state.events.lock().unwrap();
        assert_eq!(events[0], "profile");
        assert_eq!(events[1], "messages");
    }

    #[tokio::test]
    async fn deleted_message_is_skipped_without_resetting_cursor() {
        let server = MockServer::start(Scenario::Deleted).await;
        let gmail = server.gmail();

        let batch = gmail.sync(Some("100")).await.unwrap();

        assert_eq!(batch.cursor.as_deref(), Some("300"));
        assert_eq!(batch.messages.len(), 1);
        assert_eq!(batch.messages[0].id, "alive");
        assert_eq!(server.state.profile_calls.load(Ordering::SeqCst), 0);
        assert_eq!(server.state.list_calls.load(Ordering::SeqCst), 0);
        assert_eq!(server.state.message_calls.lock().unwrap().len(), 2);
    }

    #[tokio::test]
    async fn empty_history_advances_cursor() {
        let server = MockServer::start(Scenario::Normal).await;
        let gmail = server.gmail();

        let batch = gmail.sync(Some("100")).await.unwrap();

        assert!(batch.messages.is_empty());
        assert_eq!(batch.cursor.as_deref(), Some("400"));
        assert_eq!(server.state.history_calls.load(Ordering::SeqCst), 1);
    }

    #[tokio::test]
    async fn unauthorized_invalidates_token_and_retries_once() {
        let server = MockServer::start(Scenario::Unauthorized).await;
        let tokens = Arc::new(RotatingToken::default());

        let gmail = Gmail::with_base(test_client(), tokens.clone(), server.base.clone());

        let address = gmail.address().await.unwrap();

        assert_eq!(address, "usuario@example.com");
        assert_eq!(tokens.invalidations.load(Ordering::SeqCst), 1);
        assert_eq!(tokens.accesses.load(Ordering::SeqCst), 2);
        assert_eq!(server.state.profile_calls.load(Ordering::SeqCst), 2);

        let authorizations = server.state.authorizations.lock().unwrap();

        assert_eq!(
            authorizations.as_slice(),
            ["Bearer token-0", "Bearer token-1"]
        );
    }

    #[tokio::test]
    async fn repeated_unauthorized_stops_after_one_retry() {
        let server = MockServer::start(Scenario::AlwaysUnauthorized).await;
        let tokens = Arc::new(RotatingToken::default());

        let gmail = Gmail::with_base(test_client(), tokens.clone(), server.base.clone());

        let error = gmail.address().await.unwrap_err();

        assert!(has_status(&error, StatusCode::UNAUTHORIZED));
        assert!(error.to_string().contains("Token inválido"));
        assert_eq!(tokens.invalidations.load(Ordering::SeqCst), 1);
        assert_eq!(server.state.profile_calls.load(Ordering::SeqCst), 2);
    }

    #[tokio::test]
    async fn get_retries_429_and_server_errors() {
        let server = MockServer::start(Scenario::RetryGet).await;
        let gmail = server.gmail();

        assert_eq!(gmail.address().await.unwrap(), "usuario@example.com");
        assert_eq!(server.state.profile_calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn get_stops_after_three_attempts() {
        let server = MockServer::start(Scenario::RetryExhausted).await;
        let gmail = server.gmail();

        let error = gmail.address().await.unwrap_err();

        assert!(has_status(&error, StatusCode::BAD_GATEWAY));
        assert!(error.to_string().contains("Fallo persistente"));
        assert_eq!(server.state.profile_calls.load(Ordering::SeqCst), 3);
    }

    #[tokio::test]
    async fn send_never_retries_a_500() {
        let server = MockServer::start(Scenario::SendFailure).await;
        let gmail = server.gmail();

        let error = gmail.send(&outgoing()).await.unwrap_err();

        assert!(has_status(&error, StatusCode::INTERNAL_SERVER_ERROR));
        assert!(error.to_string().contains("Error interno al enviar"));
        assert_eq!(server.state.send_calls.load(Ordering::SeqCst), 1);
        assert_eq!(server.state.sent.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn rejects_header_injection_before_any_request() {
        let server = MockServer::start(Scenario::Normal).await;
        let gmail = server.gmail();

        for to in [
            "a@example.com\r\nBcc: espia@example.com",
            "a@example.com\nCc: espia@example.com",
            "a@example.com\rBcc: espia@example.com",
            "destinatario-invalido",
            "valido@example.com, invalido",
            "",
            "@example.com",
            "usuario@",
        ] {
            let mut email = outgoing();
            email.to = to.to_owned();

            assert!(gmail.send(&email).await.is_err());
            assert!(gmail.create_draft(&email).await.is_err());
        }

        for message_id in [
            "<original@example.com>\r\nBcc: espia@example.com",
            "<original@example.com>\nCc: espia@example.com",
            "<original@example.com>\rSubject: falso",
        ] {
            let mut email = outgoing();

            email.reply_to = Some(EmailMessage {
                thread_id: "thread-1".to_owned(),
                message_id_header: message_id.to_owned(),
                ..EmailMessage::default()
            });

            assert!(gmail.send(&email).await.is_err());
            assert!(gmail.create_draft(&email).await.is_err());
        }

        assert_eq!(server.state.send_calls.load(Ordering::SeqCst), 0);
        assert_eq!(server.state.draft_calls.load(Ordering::SeqCst), 0);
    }

    #[tokio::test]
    async fn long_utf8_subject_roundtrips_without_splitting_characters() {
        let server = MockServer::start(Scenario::Normal).await;
        let gmail = server.gmail();

        let mut email = outgoing();

        email.subject = format!(
            "{}{}",
            "áéíóú ñ ¡Hola! 😊🚀 日本語 ".repeat(35),
            "Último carácter 🦀"
        );

        email.body = "Línea con acentos y emoji 😊.\n".repeat(30);

        gmail.send(&email).await.unwrap();

        let sent = server.state.sent.lock().unwrap();
        assert_eq!(sent.len(), 1);

        let raw = decode_raw(&sent[0]);
        let (headers, body) = raw.split_once("\r\n\r\n").unwrap();

        let mut subject_lines = Vec::new();
        let mut collecting = false;

        for line in headers.split("\r\n") {
            if let Some(first) = line.strip_prefix("Subject:") {
                collecting = true;
                assert!(line.len() <= 78);
                subject_lines.push(first.trim());
            } else if collecting && line.starts_with(' ') {
                assert!(line.len() <= 78);
                subject_lines.push(line.trim());
            } else if collecting {
                break;
            }
        }

        let words: Vec<&str> = subject_lines
            .into_iter()
            .filter(|word| !word.is_empty())
            .collect();

        assert!(words.len() > 1);

        let mut decoded_subject = String::new();

        for word in words {
            assert!(word.len() <= 75);

            let encoded = word
                .strip_prefix("=?UTF-8?B?")
                .unwrap()
                .strip_suffix("?=")
                .unwrap();

            let bytes = STANDARD.decode(encoded).unwrap();

            // Cada palabra debe contener UTF-8 válido por separado.
            let fragment = String::from_utf8(bytes).unwrap();
            decoded_subject.push_str(&fragment);
        }

        assert_eq!(decoded_subject, email.subject);

        assert!(headers.contains("Content-Type: text/plain; charset=UTF-8"));
        assert!(headers.contains("Content-Transfer-Encoding: base64"));

        let body_lines: Vec<&str> = body.split("\r\n").filter(|line| !line.is_empty()).collect();

        assert!(body_lines.len() > 1);

        for (index, line) in body_lines.iter().enumerate() {
            assert!(line.len() <= 76);

            if index + 1 < body_lines.len() {
                assert_eq!(line.len(), 76);
            }
        }

        let bytes = STANDARD.decode(body_lines.concat()).unwrap();
        let decoded_body = String::from_utf8(bytes).unwrap();

        assert_eq!(decoded_body, normalize_crlf(&email.body));
    }

    #[tokio::test]
    async fn send_and_draft_preserve_reply_headers_and_thread() {
        let server = MockServer::start(Scenario::Normal).await;
        let gmail = server.gmail();

        let mut email = outgoing();
        email.to = "\"Apellido, Nombre\" <destino@example.com>".to_owned();

        email.reply_to = Some(EmailMessage {
            thread_id: "thread-1".to_owned(),
            message_id_header: "<original@example.com>".to_owned(),
            ..EmailMessage::default()
        });

        gmail.send(&email).await.unwrap();
        gmail.create_draft(&email).await.unwrap();

        assert_eq!(server.state.send_calls.load(Ordering::SeqCst), 1);
        assert_eq!(server.state.draft_calls.load(Ordering::SeqCst), 1);

        let sent = server.state.sent.lock().unwrap();
        let drafts = server.state.drafts.lock().unwrap();

        for message in [&sent[0], &drafts[0]["message"]] {
            assert_eq!(message["threadId"], "thread-1");

            let raw = decode_raw(message);

            assert!(raw.contains("To: \"Apellido, Nombre\" <destino@example.com>\r\n"));
            assert!(raw.contains("In-Reply-To: <original@example.com>\r\n"));
            assert!(raw.contains("References: <original@example.com>\r\n"));
        }
    }

    #[tokio::test]
    async fn search_and_thread_return_parsed_messages() {
        let server = MockServer::start(Scenario::Normal).await;
        let gmail = server.gmail();

        let empty = gmail.search("from:ana@example.com", 0).await.unwrap();
        assert!(empty.is_empty());
        assert_eq!(server.state.list_calls.load(Ordering::SeqCst), 0);

        let results = gmail.search("from:ana@example.com", 2).await.unwrap();

        assert_eq!(results.len(), 2);
        assert_eq!(results[0].id, "first");
        assert_eq!(results[1].id, "second");

        let thread = gmail.thread("thread-1").await.unwrap();

        assert_eq!(thread.len(), 2);
        assert_eq!(thread[0].id, "first");
        assert_eq!(thread[1].id, "sent");
        assert!(thread[1].from_me);
    }

    #[test]
    fn address_parser_handles_quotes_commas_and_escaped_quotes() {
        let addresses = parse_address_list(
            r#""Nombre, Apellido" <a@b.com>, "Ana \"Anita\", Pérez" <ana@example.com>, simple@example.com"#,
        );

        assert_eq!(
            addresses,
            vec![
                ("Nombre, Apellido".to_owned(), "a@b.com".to_owned()),
                (
                    "Ana \"Anita\", Pérez".to_owned(),
                    "ana@example.com".to_owned()
                ),
                (String::new(), "simple@example.com".to_owned())
            ]
        );
    }

    #[test]
    fn mime_prefers_plain_text_and_ignores_attachments() {
        let payload = json!({
            "mimeType": "multipart/mixed",
            "parts": [
                {
                    "mimeType": "text/plain",
                    "filename": "archivo.txt",
                    "body": {
                        "data": URL_SAFE.encode("Contenido descartado")
                    }
                },
                {
                    "mimeType": "text/plain",
                    "headers": [
                        {
                            "name": "Content-Disposition",
                            "value": "attachment; filename=archivo.txt"
                        }
                    ],
                    "body": {
                        "data": URL_SAFE.encode("Otro adjunto")
                    }
                },
                {
                    "mimeType": "multipart/alternative",
                    "parts": [
                        {
                            "mimeType": "text/html",
                            "body": {
                                "data": URL_SAFE.encode("<p>HTML descartado</p>")
                            }
                        },
                        {
                            "mimeType": "text/plain",
                            "body": {
                                "data": URL_SAFE.encode("Texto válido 😊")
                            }
                        }
                    ]
                }
            ]
        });

        assert_eq!(extract_body(&payload).unwrap(), "Texto válido 😊");
    }

    #[test]
    fn mime_falls_back_to_html_when_plain_text_is_empty() {
        let payload = json!({
            "mimeType": "multipart/alternative",
            "parts": [
                {
                    "mimeType": "text/plain",
                    "body": {
                        "data": URL_SAFE.encode("   \n")
                    }
                },
                {
                    "mimeType": "text/html",
                    "body": {
                        "data": URL_SAFE_NO_PAD.encode("<p>Texto HTML válido</p>")
                    }
                }
            ]
        });

        let expected = tidy(&html_to_text("<p>Texto HTML válido</p>"));

        assert_eq!(extract_body(&payload).unwrap(), expected);
    }

    #[test]
    fn gmail_base64_accepts_padded_and_unpadded_data() {
        let bytes = [0xfb, 0xff, 0xfe, 0x01];

        let padded = URL_SAFE.encode(bytes);
        let unpadded = URL_SAFE_NO_PAD.encode(bytes);

        assert!(padded.ends_with('='));
        assert!(padded.contains('-') || padded.contains('_'));
        assert!(!unpadded.ends_with('='));

        assert_eq!(decode_gmail_data(&padded).unwrap(), bytes);
        assert_eq!(decode_gmail_data(&unpadded).unwrap(), bytes);
        assert!(decode_gmail_data("%%%").is_err());
    }

    #[test]
    fn bulk_detection_accepts_unsubscribe_and_precedence_headers() {
        for (name, value) in [
            ("List-Unsubscribe", "<mailto:baja@example.com>"),
            ("list-unsubscribe", ""),
            ("Precedence", "bulk"),
            ("PRECEDENCE", "LIST"),
        ] {
            let mut message = mock_email("normal");

            message["payload"]["headers"]
                .as_array_mut()
                .unwrap()
                .push(json!({
                    "name": name,
                    "value": value
                }));

            let parsed = parse_message(&message).unwrap().unwrap();
            assert!(parsed.bulk);
        }
    }

    #[test]
    fn body_respects_maximum_character_count() {
        let text = "á😊".repeat(crate::email::MAX_BODY_CHARS);

        let payload = json!({
            "mimeType": "text/plain",
            "body": {
                "data": URL_SAFE_NO_PAD.encode(text.as_bytes())
            }
        });

        let result = extract_body(&payload).unwrap();

        assert!(result.chars().count() <= crate::email::MAX_BODY_CHARS);
        assert_eq!(result, tidy(&text));
    }

    #[test]
    fn subject_line_breaks_cannot_inject_headers() {
        let mut email = outgoing();
        email.subject = "Asunto\r\nBcc: espia@example.com".to_owned();

        let raw = build_rfc2822(&email).unwrap();
        let (headers, _) = raw.split_once("\r\n\r\n").unwrap();

        assert!(!headers.contains("\r\nBcc:"));
    }

    #[test]
    fn new_message_has_no_reply_headers_or_thread() {
        let message = outgoing_message(&outgoing()).unwrap();
        let raw = decode_raw(&message);

        assert!(message.get("threadId").is_none());
        assert!(!raw.contains("\r\nIn-Reply-To:"));
        assert!(!raw.contains("\r\nReferences:"));
    }
}

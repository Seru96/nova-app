use std::time::Duration;

use anyhow::{anyhow, bail, ensure, Context, Result};
use reqwest::{Client, StatusCode};
use serde_json::{json, Value};

const TELEGRAM_BASE: &str = "https://api.telegram.org";
const MAX_MESSAGE_CHARS: usize = 4096;
const MAX_CALLBACK_BYTES: usize = 64;
const MAX_CALLBACK_ANSWER_CHARS: usize = 200;
const MAX_RETRY_AFTER_SECS: u64 = 30;
const POLLING_TIMEOUT_MARGIN_SECS: u64 = 15;

pub struct Telegram {
    http: Client,
    token: String,
    base: String,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Button {
    pub text: String,
    pub action: ButtonAction,
}

#[derive(Debug, Clone, PartialEq)]
pub enum ButtonAction {
    Callback(String),
    Url(String),
}

pub type Keyboard = Vec<Vec<Button>>;

#[derive(Debug, Clone, PartialEq)]
pub enum Incoming {
    Message {
        chat_id: i64,
        private: bool,
        text: String,
        reply_to: Option<i64>,
        from_name: String,
    },
    Callback {
        id: String,
        chat_id: i64,
        message_id: i64,
        data: String,
    },
}

#[derive(Debug)]
struct ApiError {
    code: i64,
    description: String,
}

impl std::fmt::Display for ApiError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "Telegram API ({}): {}", self.code, self.description)
    }
}

impl std::error::Error for ApiError {}

pub fn is_unauthorized(error: &anyhow::Error) -> bool {
    error
        .downcast_ref::<ApiError>()
        .is_some_and(|error| matches!(error.code, 401 | 404))
}

impl Telegram {
    pub fn new(http: Client, token: &str) -> Result<Self> {
        Self::with_base(http, token, TELEGRAM_BASE.to_owned())
    }

    pub fn with_base(http: Client, token: &str, base: String) -> Result<Self> {
        validate_token(token)?;

        let base = base.trim_end_matches('/');

        let parsed = reqwest::Url::parse(base)
            .map_err(|_| anyhow!("La URL base de Telegram no es válida"))?;

        ensure!(
            matches!(parsed.scheme(), "http" | "https")
                && parsed.host_str().is_some()
                && parsed.username().is_empty()
                && parsed.password().is_none()
                && parsed.query().is_none()
                && parsed.fragment().is_none(),
            "La URL base de Telegram no es válida"
        );

        Ok(Self {
            http,
            token: token.to_owned(),
            base: base.to_owned(),
        })
    }

    async fn request(
        &self,
        method: &str,
        body: &Value,
        timeout: Option<Duration>,
    ) -> Result<Value> {
        let url = format!("{}/bot{}/{}", self.base, self.token, method);
        let mut retried = false;

        loop {
            let mut request = self.http.post(&url).json(body);

            if let Some(timeout) = timeout {
                request = request.timeout(timeout);
            }

            // La URL contiene el token y nunca debe formar parte del error.
            let response = request.send().await.map_err(safe_http_error)?;

            let status = response.status();

            let bytes = response.bytes().await.map_err(safe_http_error)?;

            // No se incorpora el cuerpo sin procesar a los errores.
            let payload = serde_json::from_slice::<Value>(&bytes).ok();

            let api_code = payload
                .as_ref()
                .and_then(|value| value.get("error_code"))
                .and_then(Value::as_i64);

            let code = if matches!(status, StatusCode::UNAUTHORIZED | StatusCode::NOT_FOUND) {
                i64::from(status.as_u16())
            } else {
                api_code.unwrap_or_else(|| i64::from(status.as_u16()))
            };

            let rate_limited = status == StatusCode::TOO_MANY_REQUESTS || api_code == Some(429);

            if rate_limited && !retried {
                let retry_after = payload
                    .as_ref()
                    .and_then(|value| value.pointer("/parameters/retry_after"))
                    .and_then(Value::as_u64)
                    .unwrap_or(1)
                    .min(MAX_RETRY_AFTER_SECS);

                retried = true;

                tokio::time::sleep(Duration::from_secs(retry_after)).await;

                continue;
            }

            let successful = status.is_success()
                && payload
                    .as_ref()
                    .and_then(|value| value.get("ok"))
                    .and_then(Value::as_bool)
                    == Some(true);

            if !successful {
                let description = payload
                    .as_ref()
                    .and_then(|value| value.get("description"))
                    .and_then(Value::as_str)
                    .filter(|text| !text.trim().is_empty())
                    .map(|text| self.safe_description(text))
                    .unwrap_or_else(|| {
                        if status.is_success() {
                            "Respuesta inválida de Telegram".to_owned()
                        } else {
                            status
                                .canonical_reason()
                                .unwrap_or("Error desconocido de Telegram")
                                .to_owned()
                        }
                    });

                return Err(ApiError { code, description }.into());
            }

            let mut payload = payload.context("Respuesta JSON inválida de Telegram")?;

            let result = payload
                .get_mut("result")
                .context("Falta el campo result en la respuesta de Telegram")?
                .take();

            return Ok(result);
        }
    }

    fn safe_description(&self, description: &str) -> String {
        // Una respuesta de error podría incluir la URL solicitada.
        let encoded_token = self.token.replace(':', "%3A");
        let encoded_token_lower = self.token.replace(':', "%3a");

        if description.contains(&self.token)
            || description.contains(&encoded_token)
            || description.contains(&encoded_token_lower)
        {
            return "Telegram devolvió un error con información sensible".to_owned();
        }

        description.chars().take(1000).collect()
    }

    pub async fn me(&self) -> Result<String> {
        let result = self.request("getMe", &json!({}), None).await?;

        let username = result
            .get("username")
            .and_then(Value::as_str)
            .filter(|username| !username.trim().is_empty())
            .context("Telegram no devolvió el nombre de usuario del bot")?;

        Ok(username.to_owned())
    }

    pub async fn updates(&self, offset: i64, timeout_secs: u64) -> Result<(Vec<Incoming>, i64)> {
        let http_timeout = timeout_secs
            .checked_add(POLLING_TIMEOUT_MARGIN_SECS)
            .context("El tiempo de espera de Telegram es demasiado grande")?;

        let body = json!({
            "offset": offset,
            "timeout": timeout_secs,
            "allowed_updates": ["message", "callback_query"]
        });

        let result = self
            .request("getUpdates", &body, Some(Duration::from_secs(http_timeout)))
            .await?;

        let updates = result
            .as_array()
            .context("Telegram no devolvió una lista de actualizaciones")?;

        let mut incoming = Vec::new();
        let mut highest_id: Option<i64> = None;

        for update in updates {
            let Some(update_id) = update.get("update_id").and_then(Value::as_i64) else {
                continue;
            };

            // El offset avanza incluso si se ignora el contenido.
            highest_id = Some(
                highest_id
                    .map(|current| current.max(update_id))
                    .unwrap_or(update_id),
            );

            if let Some(message) = parse_update(update) {
                incoming.push(message);
            }
        }

        let next_offset = match highest_id {
            Some(id) => id
                .checked_add(1)
                .context("El identificador de actualización está fuera de rango")?,
            None => offset,
        };

        Ok((incoming, next_offset))
    }

    pub async fn send(&self, chat_id: i64, html: &str, keyboard: &Keyboard) -> Result<i64> {
        let body = message_body(chat_id, html, keyboard)?;

        let result = self.request("sendMessage", &body, None).await?;

        result
            .get("message_id")
            .and_then(Value::as_i64)
            .context("Telegram no devolvió el identificador del mensaje")
    }

    pub async fn edit(
        &self,
        chat_id: i64,
        message_id: i64,
        html: &str,
        keyboard: &Keyboard,
    ) -> Result<()> {
        let mut body = message_body(chat_id, html, keyboard)?;

        body["message_id"] = json!(message_id);

        // Una lista vacía elimina el teclado anterior.
        if keyboard.is_empty() {
            body["reply_markup"] = json!({
                "inline_keyboard": []
            });
        }

        match self.request("editMessageText", &body, None).await {
            Ok(_) => Ok(()),
            Err(error)
                if error.downcast_ref::<ApiError>().is_some_and(|api| {
                    api.code == 400
                        && api
                            .description
                            .to_ascii_lowercase()
                            .contains("message is not modified")
                }) =>
            {
                Ok(())
            }
            Err(error) => Err(error),
        }
    }

    pub async fn answer_callback(&self, id: &str, text: &str) -> Result<()> {
        let text: String = text.chars().take(MAX_CALLBACK_ANSWER_CHARS).collect();

        let body = json!({
            "callback_query_id": id,
            "text": text
        });

        self.request("answerCallbackQuery", &body, None).await?;

        Ok(())
    }
}

fn validate_token(token: &str) -> Result<()> {
    let Some((bot_id, secret)) = token.split_once(':') else {
        bail!("Formato de token de Telegram inválido");
    };

    ensure!(
        !bot_id.is_empty()
            && bot_id.bytes().all(|byte| byte.is_ascii_digit())
            && !secret.is_empty()
            && secret
                .bytes()
                .all(|byte| { byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'-') }),
        "Formato de token de Telegram inválido"
    );

    Ok(())
}

fn safe_http_error(error: reqwest::Error) -> anyhow::Error {
    let error = error.without_url();

    // Se descarta la cadena de causas para evitar URLs en errores internos.
    if error.is_timeout() {
        anyhow!("Se agotó el tiempo de espera de Telegram")
    } else if error.is_connect() {
        anyhow!("No se pudo establecer la conexión con Telegram")
    } else if error.is_builder() {
        anyhow!("No se pudo construir la petición de Telegram")
    } else if error.is_redirect() {
        anyhow!("Error de redirección de Telegram")
    } else if error.is_decode() {
        anyhow!("No se pudo decodificar la respuesta de Telegram")
    } else if error.is_body() {
        anyhow!("No se pudo leer el cuerpo de la respuesta de Telegram")
    } else {
        anyhow!("Error de comunicación con Telegram")
    }
}

fn parse_update(update: &Value) -> Option<Incoming> {
    if let Some(message) = update.get("message") {
        return parse_incoming_message(message);
    }

    if let Some(callback) = update.get("callback_query") {
        return parse_incoming_callback(callback);
    }

    None
}

fn parse_incoming_message(message: &Value) -> Option<Incoming> {
    let chat_id = message.pointer("/chat/id")?.as_i64()?;

    let private = message.pointer("/chat/type").and_then(Value::as_str) == Some("private");

    let text = message
        .get("text")?
        .as_str()
        .filter(|text| !text.is_empty())?
        .to_owned();

    let reply_to = message
        .pointer("/reply_to_message/message_id")
        .and_then(Value::as_i64);

    let from_name = message.get("from").map(sender_name).unwrap_or_default();

    Some(Incoming::Message {
        chat_id,
        private,
        text,
        reply_to,
        from_name,
    })
}

fn sender_name(sender: &Value) -> String {
    let first_name = sender
        .get("first_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();

    let last_name = sender
        .get("last_name")
        .and_then(Value::as_str)
        .unwrap_or_default()
        .trim();

    match (first_name.is_empty(), last_name.is_empty()) {
        (false, false) => format!("{first_name} {last_name}"),
        (false, true) => first_name.to_owned(),
        (true, false) => last_name.to_owned(),
        (true, true) => sender
            .get("username")
            .and_then(Value::as_str)
            .unwrap_or_default()
            .trim()
            .to_owned(),
    }
}

fn parse_incoming_callback(callback: &Value) -> Option<Incoming> {
    let id = callback
        .get("id")?
        .as_str()
        .filter(|id| !id.is_empty())?
        .to_owned();

    let chat_id = callback.pointer("/message/chat/id")?.as_i64()?;
    let message_id = callback.pointer("/message/message_id")?.as_i64()?;

    let data = callback
        .get("data")?
        .as_str()
        .filter(|data| !data.is_empty())?
        .to_owned();

    Some(Incoming::Callback {
        id,
        chat_id,
        message_id,
        data,
    })
}

fn keyboard_json(keyboard: &Keyboard) -> Result<Value> {
    let mut rows = Vec::with_capacity(keyboard.len());

    for row in keyboard {
        let mut buttons = Vec::with_capacity(row.len());

        for button in row {
            let value = match &button.action {
                ButtonAction::Callback(data) => {
                    ensure!(
                        !data.is_empty() && data.len() <= MAX_CALLBACK_BYTES,
                        "Los datos del botón deben ocupar entre 1 y 64 bytes"
                    );

                    json!({
                        "text": button.text,
                        "callback_data": data
                    })
                }
                ButtonAction::Url(url) => {
                    json!({
                        "text": button.text,
                        "url": url
                    })
                }
            };

            buttons.push(value);
        }

        if !buttons.is_empty() {
            rows.push(Value::Array(buttons));
        }
    }

    Ok(json!({
        "inline_keyboard": rows
    }))
}

fn message_body(chat_id: i64, html: &str, keyboard: &Keyboard) -> Result<Value> {
    // Se valida el teclado antes de realizar cualquier petición.
    let markup = keyboard_json(keyboard)?;

    let mut body = json!({
        "chat_id": chat_id,
        "text": truncate_html(html, MAX_MESSAGE_CHARS),
        "parse_mode": "HTML",
        "link_preview_options": {
            "is_disabled": true
        }
    });

    if !keyboard.is_empty() {
        body["reply_markup"] = markup;
    }

    Ok(body)
}

pub fn escape(text: &str) -> String {
    let mut escaped = String::with_capacity(text.len());

    for ch in text.chars() {
        match ch {
            '&' => escaped.push_str("&amp;"),
            '<' => escaped.push_str("&lt;"),
            '>' => escaped.push_str("&gt;"),
            '"' => escaped.push_str("&quot;"),
            _ => escaped.push(ch),
        }
    }

    escaped
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HtmlTag {
    Bold,
    Italic,
    Code,
    Pre,
    Strong,
    Emphasis,
    Underline,
    Inserted,
    Strike,
    StrikeLong,
    Deleted,
    Anchor,
    Blockquote,
    Span,
    Spoiler,
    Emoji,
}

impl HtmlTag {
    fn parse(name: &str) -> Option<Self> {
        match name.to_ascii_lowercase().as_str() {
            "b" => Some(Self::Bold),
            "i" => Some(Self::Italic),
            "code" => Some(Self::Code),
            "pre" => Some(Self::Pre),
            "strong" => Some(Self::Strong),
            "em" => Some(Self::Emphasis),
            "u" => Some(Self::Underline),
            "ins" => Some(Self::Inserted),
            "s" => Some(Self::Strike),
            "strike" => Some(Self::StrikeLong),
            "del" => Some(Self::Deleted),
            "a" => Some(Self::Anchor),
            "blockquote" => Some(Self::Blockquote),
            "span" => Some(Self::Span),
            "tg-spoiler" => Some(Self::Spoiler),
            "tg-emoji" => Some(Self::Emoji),
            _ => None,
        }
    }

    fn closing(self) -> &'static str {
        match self {
            Self::Bold => "</b>",
            Self::Italic => "</i>",
            Self::Code => "</code>",
            Self::Pre => "</pre>",
            Self::Strong => "</strong>",
            Self::Emphasis => "</em>",
            Self::Underline => "</u>",
            Self::Inserted => "</ins>",
            Self::Strike => "</s>",
            Self::StrikeLong => "</strike>",
            Self::Deleted => "</del>",
            Self::Anchor => "</a>",
            Self::Blockquote => "</blockquote>",
            Self::Span => "</span>",
            Self::Spoiler => "</tg-spoiler>",
            Self::Emoji => "</tg-emoji>",
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum HtmlToken {
    Open(HtmlTag),
    Close(HtmlTag),
    Other,
}

fn parse_html_tag(raw: &str) -> HtmlToken {
    let Some(inner) = raw
        .strip_prefix('<')
        .and_then(|value| value.strip_suffix('>'))
    else {
        return HtmlToken::Other;
    };

    let inner = inner.trim();

    if inner.is_empty() || inner.ends_with('/') {
        return HtmlToken::Other;
    }

    let (closing, inner) = match inner.strip_prefix('/') {
        Some(inner) => (true, inner.trim_start()),
        None => (false, inner),
    };

    let name = inner.split_ascii_whitespace().next().unwrap_or_default();

    match HtmlTag::parse(name) {
        Some(tag) if closing => HtmlToken::Close(tag),
        Some(tag) => HtmlToken::Open(tag),
        None => HtmlToken::Other,
    }
}

fn html_tag_end(input: &str) -> Option<usize> {
    let mut quote: Option<char> = None;

    for (index, ch) in input.char_indices() {
        if let Some(current_quote) = quote {
            if ch == current_quote {
                quote = None;
            }

            continue;
        }

        match ch {
            '"' | '\'' => quote = Some(ch),
            '>' => return Some(index + 1),
            '<' if index != 0 => return None,
            _ => {}
        }
    }

    None
}

fn html_entity_end(input: &str) -> Option<usize> {
    let inner = input.strip_prefix('&')?;

    for (index, ch) in inner.char_indices() {
        if ch == ';' {
            let entity = &inner[..index];

            if entity.is_empty() {
                return None;
            }

            let valid = if let Some(hex) = entity
                .strip_prefix("#x")
                .or_else(|| entity.strip_prefix("#X"))
            {
                !hex.is_empty() && hex.bytes().all(|byte| byte.is_ascii_hexdigit())
            } else if let Some(decimal) = entity.strip_prefix('#') {
                !decimal.is_empty() && decimal.bytes().all(|byte| byte.is_ascii_digit())
            } else {
                entity.bytes().all(|byte| byte.is_ascii_alphanumeric())
            };

            return valid.then_some(index + 2);
        }

        if !ch.is_ascii_alphanumeric() && ch != '#' {
            return None;
        }
    }

    None
}

fn truncate_html(html: &str, limit: usize) -> String {
    if limit == 0 {
        return String::new();
    }

    if html.chars().take(limit.saturating_add(1)).count() <= limit {
        return html.to_owned();
    }

    let mut output = String::with_capacity(limit.min(html.len()));
    let mut open_tags: Vec<HtmlTag> = Vec::new();
    let mut closing_chars = 0usize;
    let mut used_chars = 0usize;
    let mut position = 0usize;

    // Se reserva espacio para los cierres pendientes y la elipsis.
    while position < html.len() {
        let remaining = &html[position..];

        let Some(first) = remaining.chars().next() else {
            break;
        };

        let (end, token) = match first {
            '<' => {
                let Some(end) = html_tag_end(remaining) else {
                    break;
                };

                (end, parse_html_tag(&remaining[..end]))
            }
            '&' => {
                let end = html_entity_end(remaining).unwrap_or(1);
                (end, HtmlToken::Other)
            }
            _ => (first.len_utf8(), HtmlToken::Other),
        };

        let raw = &remaining[..end];
        let raw_chars = raw.chars().count();

        let next_closing_chars = match token {
            HtmlToken::Open(tag) => closing_chars.saturating_add(tag.closing().len()),
            HtmlToken::Close(tag) if open_tags.last() == Some(&tag) => {
                closing_chars.saturating_sub(tag.closing().len())
            }
            _ => closing_chars,
        };

        let required = used_chars
            .saturating_add(raw_chars)
            .saturating_add(next_closing_chars)
            .saturating_add(1);

        if required > limit {
            break;
        }

        match token {
            HtmlToken::Open(tag) => open_tags.push(tag),
            HtmlToken::Close(tag) if open_tags.last() == Some(&tag) => {
                open_tags.pop();
            }
            _ => {}
        }

        closing_chars = next_closing_chars;
        used_chars += raw_chars;

        output.push_str(raw);
        position += end;
    }

    // Los cierres se escriben en orden inverso.
    for tag in open_tags.into_iter().rev() {
        output.push_str(tag.closing());
    }

    output.push('…');

    output
}

#[cfg(test)]
mod tests {
    use super::*;

    use std::collections::VecDeque;
    use std::sync::{Arc, Mutex};

    use axum::extract::{Path, State};
    use axum::http::StatusCode;
    use axum::response::{IntoResponse, Response};
    use axum::routing::post;
    use axum::{Json, Router};
    use tokio::net::TcpListener;
    use tokio::task::JoinHandle;

    const TEST_TOKEN: &str = "123456789:ABC_def-123XYZ";

    type SharedState = Arc<Mutex<MockState>>;

    #[derive(Debug)]
    struct MockReply {
        status: StatusCode,
        body: Value,
    }

    impl MockReply {
        fn success(result: Value) -> Self {
            Self {
                status: StatusCode::OK,
                body: json!({
                    "ok": true,
                    "result": result
                }),
            }
        }

        fn error(status: StatusCode, code: i64, description: &str) -> Self {
            Self {
                status,
                body: json!({
                    "ok": false,
                    "error_code": code,
                    "description": description
                }),
            }
        }

        fn rate_limited(retry_after: u64) -> Self {
            Self {
                status: StatusCode::TOO_MANY_REQUESTS,
                body: json!({
                    "ok": false,
                    "error_code": 429,
                    "description": "Too Many Requests",
                    "parameters": {
                        "retry_after": retry_after
                    }
                }),
            }
        }
    }

    #[derive(Debug, Default)]
    struct MockState {
        calls: Vec<(String, Value)>,
        replies: VecDeque<MockReply>,
        invalid_path: bool,
    }

    struct MockServer {
        base: String,
        state: SharedState,
        task: JoinHandle<()>,
    }

    impl MockServer {
        async fn start(replies: Vec<MockReply>) -> Self {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();

            let address = listener.local_addr().unwrap();

            let state = Arc::new(Mutex::new(MockState {
                calls: Vec::new(),
                replies: replies.into(),
                invalid_path: false,
            }));

            let app = Router::new()
                .route("/{bot}/{method}", post(mock_handler))
                .with_state(state.clone());

            let task = tokio::spawn(async move {
                axum::serve(listener, app).await.unwrap();
            });

            Self {
                base: format!("http://{address}"),
                state,
                task,
            }
        }

        fn telegram(&self) -> Telegram {
            Telegram::with_base(test_client(), TEST_TOKEN, self.base.clone()).unwrap()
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
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    async fn mock_handler(
        State(state): State<SharedState>,
        Path((bot, method)): Path<(String, String)>,
        Json(body): Json<Value>,
    ) -> Response {
        let mut state = state.lock().unwrap();

        if bot != format!("bot{TEST_TOKEN}") {
            state.invalid_path = true;

            return (
                StatusCode::NOT_FOUND,
                Json(json!({
                    "ok": false,
                    "error_code": 404,
                    "description": "Not Found"
                })),
            )
                .into_response();
        }

        state.calls.push((method, body));

        let reply = state.replies.pop_front().unwrap_or_else(|| {
            MockReply::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                500,
                "Petición inesperada",
            )
        });

        (reply.status, Json(reply.body)).into_response()
    }

    fn sample_keyboard() -> Keyboard {
        vec![
            vec![
                Button {
                    text: "Aceptar".to_owned(),
                    action: ButtonAction::Callback("accept:42".to_owned()),
                },
                Button {
                    text: "Rechazar".to_owned(),
                    action: ButtonAction::Callback("reject:42".to_owned()),
                },
            ],
            vec![Button {
                text: "Abrir".to_owned(),
                action: ButtonAction::Url("https://example.com/mensaje/42".to_owned()),
            }],
        ]
    }

    #[test]
    fn token_validation_accepts_expected_format() {
        for token in ["1:a", "123456:ABC", "123456:abc_DEF-123", TEST_TOKEN] {
            assert!(Telegram::new(test_client(), token).is_ok());
        }
    }

    #[test]
    fn invalid_tokens_are_rejected_without_exposing_them() {
        for token in [
            "",
            "123456",
            ":secret",
            "123456:",
            "abc:secret",
            "12a:secret",
            "123:abc:def",
            "123:abc/def",
            "123:abc?def",
            "123:abc#def",
            "123:abc def",
            "123:abc\n",
            " 123:abc",
            "123:áéíóú",
            "１２３:abc",
        ] {
            let error = Telegram::new(test_client(), token)
                .err()
                .expect("El token debería ser inválido");

            assert_eq!(error.to_string(), "Formato de token de Telegram inválido");
        }
    }

    #[tokio::test]
    async fn get_me_returns_bot_username() {
        let server = MockServer::start(vec![MockReply::success(json!({
            "id": 123456789,
            "is_bot": true,
            "first_name": "Asistente",
            "username": "asistente_bot"
        }))])
        .await;

        let telegram = server.telegram();

        let username = telegram.me().await.unwrap();

        assert_eq!(username, "asistente_bot");

        let state = server.state.lock().unwrap();

        assert!(!state.invalid_path);
        assert_eq!(state.calls.len(), 1);
        assert_eq!(state.calls[0].0, "getMe");
        assert_eq!(state.calls[0].1, json!({}));
    }

    #[tokio::test]
    async fn send_message_includes_html_keyboard_and_disabled_previews() {
        let server = MockServer::start(vec![MockReply::success(json!({
            "message_id": 987,
            "chat": { "id": -1001234567890_i64 }
        }))])
        .await;

        let telegram = server.telegram();
        let keyboard = sample_keyboard();

        let message_id = telegram
            .send(-1001234567890, "<b>Hola</b> &amp; bienvenido 😊", &keyboard)
            .await
            .unwrap();

        assert_eq!(message_id, 987);

        let state = server.state.lock().unwrap();

        assert!(!state.invalid_path);
        assert_eq!(state.calls.len(), 1);

        let (method, body) = &state.calls[0];

        assert_eq!(method, "sendMessage");

        assert_eq!(
            body,
            &json!({
                "chat_id": -1001234567890_i64,
                "text": "<b>Hola</b> &amp; bienvenido 😊",
                "parse_mode": "HTML",
                "link_preview_options": {
                    "is_disabled": true
                },
                "reply_markup": {
                    "inline_keyboard": [
                        [
                            {
                                "text": "Aceptar",
                                "callback_data": "accept:42"
                            },
                            {
                                "text": "Rechazar",
                                "callback_data": "reject:42"
                            }
                        ],
                        [
                            {
                                "text": "Abrir",
                                "url": "https://example.com/mensaje/42"
                            }
                        ]
                    ]
                }
            })
        );
    }

    #[tokio::test]
    async fn send_without_keyboard_omits_reply_markup() {
        let server = MockServer::start(vec![MockReply::success(json!({ "message_id": 42 }))]).await;

        let telegram = server.telegram();

        let message_id = telegram
            .send(123, "Mensaje sencillo", &Vec::new())
            .await
            .unwrap();

        assert_eq!(message_id, 42);

        let state = server.state.lock().unwrap();
        let body = &state.calls[0].1;

        assert!(body.get("reply_markup").is_none());
        assert_eq!(body["parse_mode"], "HTML");
        assert_eq!(body["link_preview_options"]["is_disabled"], true);
    }

    #[tokio::test]
    async fn callback_limit_is_checked_in_bytes_before_sending() {
        let server = MockServer::start(vec![MockReply::success(json!({ "message_id": 1 }))]).await;

        let telegram = server.telegram();

        for data in ["a".repeat(65), "á".repeat(33), "😊".repeat(17)] {
            let keyboard = vec![vec![Button {
                text: "Acción".to_owned(),
                action: ButtonAction::Callback(data),
            }]];

            let send_error = telegram.send(123, "Prueba", &keyboard).await.unwrap_err();

            assert!(send_error.to_string().contains("64 bytes"));

            let edit_error = telegram
                .edit(123, 42, "Prueba", &keyboard)
                .await
                .unwrap_err();

            assert!(edit_error.to_string().contains("64 bytes"));
        }

        {
            let state = server.state.lock().unwrap();

            assert!(state.calls.is_empty());
        }

        let valid_keyboard = vec![vec![Button {
            text: "Acción".to_owned(),
            action: ButtonAction::Callback("😊".repeat(16)),
        }]];

        telegram.send(123, "Prueba", &valid_keyboard).await.unwrap();

        let state = server.state.lock().unwrap();

        assert_eq!(state.calls.len(), 1);
    }

    #[tokio::test]
    async fn updates_parse_messages_callbacks_and_advance_offset() {
        let server = MockServer::start(vec![MockReply::success(json!([
            {
                "update_id": 101,
                "message": {
                    "message_id": 20,
                    "chat": {
                        "id": 123456789,
                        "type": "private"
                    },
                    "from": {
                        "first_name": "Ana",
                        "last_name": "Pérez",
                        "username": "ana"
                    },
                    "text": "Hola 😊",
                    "reply_to_message": {
                        "message_id": 19
                    }
                }
            },
            {
                "update_id": 103,
                "callback_query": {
                    "id": "callback-1",
                    "message": {
                        "message_id": 25,
                        "chat": {
                            "id": -1001234567890_i64,
                            "type": "supergroup"
                        }
                    },
                    "data": "accept:42"
                }
            },
            {
                "update_id": 102,
                "message": {
                    "chat": {
                        "id": -987654321,
                        "type": "group"
                    },
                    "from": {
                        "username": "usuario"
                    },
                    "text": "Mensaje del grupo"
                }
            },
            {
                "update_id": 110,
                "message": {
                    "chat": {
                        "id": 123,
                        "type": "private"
                    },
                    "photo": [
                        { "file_id": "foto" }
                    ]
                }
            },
            {
                "update_id": 108,
                "callback_query": {
                    "id": "sin-datos",
                    "message": {
                        "message_id": 30,
                        "chat": { "id": 123 }
                    }
                }
            },
            {
                "update_id": 109,
                "edited_message": {
                    "text": "Actualización ignorada"
                }
            }
        ]))])
        .await;

        let telegram = server.telegram();

        let (updates, offset) = telegram.updates(100, 25).await.unwrap();

        assert_eq!(offset, 111);

        assert_eq!(
            updates,
            vec![
                Incoming::Message {
                    chat_id: 123456789,
                    private: true,
                    text: "Hola 😊".to_owned(),
                    reply_to: Some(19),
                    from_name: "Ana Pérez".to_owned(),
                },
                Incoming::Callback {
                    id: "callback-1".to_owned(),
                    chat_id: -1001234567890,
                    message_id: 25,
                    data: "accept:42".to_owned(),
                },
                Incoming::Message {
                    chat_id: -987654321,
                    private: false,
                    text: "Mensaje del grupo".to_owned(),
                    reply_to: None,
                    from_name: "usuario".to_owned(),
                },
            ]
        );

        let state = server.state.lock().unwrap();

        assert_eq!(state.calls.len(), 1);
        assert_eq!(state.calls[0].0, "getUpdates");

        assert_eq!(
            state.calls[0].1,
            json!({
                "offset": 100,
                "timeout": 25,
                "allowed_updates": ["message", "callback_query"]
            })
        );
    }

    #[tokio::test]
    async fn empty_updates_preserve_the_offset() {
        let server = MockServer::start(vec![
            MockReply::success(json!([])),
            MockReply::success(json!([])),
        ])
        .await;

        let telegram = server.telegram();

        let (updates, offset) = telegram.updates(777, 0).await.unwrap();

        assert!(updates.is_empty());
        assert_eq!(offset, 777);

        let (updates, offset) = telegram.updates(-10, 0).await.unwrap();

        assert!(updates.is_empty());
        assert_eq!(offset, -10);
    }

    #[tokio::test]
    async fn ignored_updates_still_advance_the_offset() {
        let server = MockServer::start(vec![MockReply::success(json!([
            {
                "update_id": 500,
                "message": {
                    "chat": { "id": 123 },
                    "sticker": { "file_id": "sticker" }
                }
            },
            {
                "update_id": 505,
                "callback_query": {
                    "id": "inline",
                    "inline_message_id": "inline-message",
                    "data": "accion"
                }
            },
            {
                "update_id": 503,
                "callback_query": {
                    "id": "sin-data"
                }
            },
            {
                "update_id": 504,
                "message": {
                    "chat": { "id": 123 },
                    "text": ""
                }
            }
        ]))])
        .await;

        let telegram = server.telegram();

        let (updates, offset) = telegram.updates(500, 0).await.unwrap();

        assert!(updates.is_empty());
        assert_eq!(offset, 506);
    }

    #[tokio::test]
    async fn long_html_is_truncated_before_sending() {
        let server = MockServer::start(vec![MockReply::success(json!({ "message_id": 50 }))]).await;

        let telegram = server.telegram();

        let html = format!(
            "<b><i><pre><code>{}</code></pre></i></b>",
            "á😊&amp;".repeat(1200)
        );

        telegram.send(123, &html, &Vec::new()).await.unwrap();

        let state = server.state.lock().unwrap();

        let sent = state.calls[0].1["text"].as_str().unwrap();

        assert!(sent.chars().count() <= MAX_MESSAGE_CHARS);
        assert!(sent.starts_with("<b><i><pre><code>"));
        assert!(sent.ends_with("</code></pre></i></b>…"));

        let inner = sent
            .strip_prefix("<b><i><pre><code>")
            .unwrap()
            .strip_suffix("</code></pre></i></b>…")
            .unwrap();

        let without_entities = inner.replace("&amp;", "");

        assert!(!without_entities.contains('&'));
        assert!(!without_entities.contains('<'));
        assert!(!without_entities.contains('>'));
    }

    #[test]
    fn short_html_is_preserved_exactly() {
        let html = "<b>Hola</b> &amp; <i>adiós 😊</i>";

        assert_eq!(truncate_html(html, 4096), html);

        let exact = "😊".repeat(4096);

        assert_eq!(truncate_html(&exact, 4096), exact);
    }

    #[test]
    fn plain_text_truncation_respects_unicode_boundaries() {
        let text = "😊".repeat(5000);

        let result = truncate_html(&text, 4096);

        assert_eq!(result.chars().count(), 4096);
        assert_eq!(result, format!("{}…", "😊".repeat(4095)));
    }

    #[test]
    fn truncation_does_not_split_named_or_numeric_entities() {
        for entity in ["&amp;", "&quot;", "&#128522;", "&#x1F60A;"] {
            let text = format!("12345{entity}abcdef");

            for limit in 6..(6 + entity.chars().count()) {
                let result = truncate_html(&text, limit);

                assert_eq!(result, "12345…");
                assert!(result.chars().count() <= limit);
            }

            let limit = 6 + entity.chars().count();

            assert_eq!(truncate_html(&text, limit), format!("12345{entity}…"));
        }
    }

    #[test]
    fn truncation_closes_tags_in_reverse_order() {
        let html = format!("<b><i>{}</i></b>", "x".repeat(100));

        let result = truncate_html(&html, 25);

        assert_eq!(result, "<b><i>xxxxxxxxxx</i></b>…");
        assert_eq!(result.chars().count(), 25);
    }

    #[test]
    fn truncation_does_not_split_an_opening_tag() {
        let html = "12345<code>contenido largo</code>";

        assert_eq!(truncate_html(html, 10), "12345…");
    }

    #[test]
    fn truncation_preserves_attributes_and_quoted_angle_brackets() {
        let html = format!(
            r#"<a href="https://example.com/?q=1>0">{}</a>"#,
            "texto".repeat(100)
        );

        let result = truncate_html(&html, 80);

        assert!(result.starts_with(r#"<a href="https://example.com/?q=1>0">"#));

        assert!(result.ends_with("</a>…"));
        assert!(result.chars().count() <= 80);
    }

    #[test]
    fn truncation_handles_tiny_limits() {
        assert_eq!(truncate_html("abcdef", 0), "");
        assert_eq!(truncate_html("abcdef", 1), "…");
        assert_eq!(truncate_html("abcdef", 2), "a…");
        assert_eq!(truncate_html("<b>abc</b>", 3), "…");
        assert_eq!(truncate_html("", 0), "");
    }

    #[tokio::test]
    async fn edit_uses_message_id_and_can_remove_keyboard() {
        let server = MockServer::start(vec![MockReply::success(json!({
            "message_id": 42
        }))])
        .await;

        let telegram = server.telegram();

        telegram
            .edit(123, 42, "<i>Editado</i>", &Vec::new())
            .await
            .unwrap();

        let state = server.state.lock().unwrap();

        assert_eq!(state.calls.len(), 1);
        assert_eq!(state.calls[0].0, "editMessageText");

        assert_eq!(
            state.calls[0].1,
            json!({
                "chat_id": 123,
                "message_id": 42,
                "text": "<i>Editado</i>",
                "parse_mode": "HTML",
                "link_preview_options": {
                    "is_disabled": true
                },
                "reply_markup": {
                    "inline_keyboard": []
                }
            })
        );
    }

    #[tokio::test]
    async fn edit_treats_not_modified_as_success() {
        let server = MockServer::start(vec![MockReply::error(
            StatusCode::BAD_REQUEST,
            400,
            "Bad Request: message is not modified: specified new message content is unchanged",
        )])
        .await;

        let telegram = server.telegram();

        telegram
            .edit(123, 42, "Sin cambios", &sample_keyboard())
            .await
            .unwrap();

        let state = server.state.lock().unwrap();

        assert_eq!(state.calls.len(), 1);
    }

    #[tokio::test]
    async fn edit_propagates_other_errors() {
        let server = MockServer::start(vec![MockReply::error(
            StatusCode::BAD_REQUEST,
            400,
            "Bad Request: message to edit not found",
        )])
        .await;

        let telegram = server.telegram();

        let error = telegram
            .edit(123, 42, "Texto", &Vec::new())
            .await
            .unwrap_err();

        assert!(error.to_string().contains("message to edit not found"));
        assert!(!is_unauthorized(&error));
    }

    #[tokio::test]
    async fn callback_answer_is_limited_to_200_unicode_characters() {
        let server = MockServer::start(vec![MockReply::success(json!(true))]).await;

        let telegram = server.telegram();

        let text = "á😊".repeat(150);

        telegram
            .answer_callback("callback-123", &text)
            .await
            .unwrap();

        let state = server.state.lock().unwrap();

        assert_eq!(state.calls.len(), 1);
        assert_eq!(state.calls[0].0, "answerCallbackQuery");

        let body = &state.calls[0].1;

        assert_eq!(body["callback_query_id"], "callback-123");

        let answer = body["text"].as_str().unwrap();

        assert_eq!(answer.chars().count(), 200);
        assert_eq!(answer, "á😊".repeat(100));
    }

    #[tokio::test]
    async fn rate_limit_retries_once_and_preserves_request_body() {
        let server = MockServer::start(vec![
            MockReply::rate_limited(0),
            MockReply::success(json!({
                "message_id": 456
            })),
        ])
        .await;

        let telegram = server.telegram();

        let message_id = telegram
            .send(123, "<b>Prueba</b>", &sample_keyboard())
            .await
            .unwrap();

        assert_eq!(message_id, 456);

        let state = server.state.lock().unwrap();

        assert_eq!(state.calls.len(), 2);
        assert_eq!(state.calls[0].0, "sendMessage");
        assert_eq!(state.calls[0], state.calls[1]);
    }

    #[tokio::test]
    async fn repeated_rate_limit_stops_after_one_retry() {
        let server = MockServer::start(vec![
            MockReply::rate_limited(0),
            MockReply::rate_limited(0),
            MockReply::success(json!({ "message_id": 999 })),
        ])
        .await;

        let telegram = server.telegram();

        let error = telegram.send(123, "Prueba", &Vec::new()).await.unwrap_err();

        let api = error.downcast_ref::<ApiError>().unwrap();

        assert_eq!(api.code, 429);
        assert!(api.description.contains("Too Many Requests"));
        assert!(!is_unauthorized(&error));

        let state = server.state.lock().unwrap();

        assert_eq!(state.calls.len(), 2);
        assert_eq!(state.replies.len(), 1);
    }

    #[tokio::test]
    async fn server_error_does_not_repeat_send_message() {
        let server = MockServer::start(vec![
            MockReply::error(
                StatusCode::INTERNAL_SERVER_ERROR,
                500,
                "Internal Server Error",
            ),
            MockReply::success(json!({ "message_id": 999 })),
        ])
        .await;

        let telegram = server.telegram();

        let error = telegram.send(123, "Prueba", &Vec::new()).await.unwrap_err();

        assert!(error.to_string().contains("Internal Server Error"));

        let state = server.state.lock().unwrap();

        assert_eq!(state.calls.len(), 1);
        assert_eq!(state.replies.len(), 1);
    }

    #[tokio::test]
    async fn unauthorized_and_not_found_are_recognized() {
        for (status, code) in [
            (StatusCode::UNAUTHORIZED, 401),
            (StatusCode::NOT_FOUND, 404),
        ] {
            let server =
                MockServer::start(vec![MockReply::error(status, code, "Bot no disponible")]).await;

            let telegram = server.telegram();

            let error = telegram
                .me()
                .await
                .context("No se pudo consultar el bot")
                .unwrap_err();

            assert!(is_unauthorized(&error));
            assert!(!format!("{error:#}").contains(TEST_TOKEN));
            assert!(!format!("{error:?}").contains(TEST_TOKEN));
        }
    }

    #[tokio::test]
    async fn api_error_code_is_checked_even_with_http_200() {
        let server =
            MockServer::start(vec![MockReply::error(StatusCode::OK, 401, "Unauthorized")]).await;

        let telegram = server.telegram();

        let error = telegram.me().await.unwrap_err();

        assert!(is_unauthorized(&error));
    }

    #[tokio::test]
    async fn connection_error_never_contains_the_token() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();

        let address = listener.local_addr().unwrap();

        // Se libera el puerto para provocar un error de conexión.
        drop(listener);

        let base = format!("http://{address}");

        let telegram = Telegram::with_base(test_client(), TEST_TOKEN, base.clone()).unwrap();

        let error = telegram.me().await.unwrap_err();

        assert!(!is_unauthorized(&error));

        let representations = [
            error.to_string(),
            format!("{error:#}"),
            format!("{error:?}"),
            format!("{error:#?}"),
        ];

        for representation in representations {
            assert!(!representation.contains(TEST_TOKEN));
            assert!(!representation.contains("ABC_def-123XYZ"));
            assert!(!representation.contains(&base));
            assert!(!representation.contains("/bot"));
        }

        for cause in error.chain() {
            assert!(!cause.to_string().contains(TEST_TOKEN));
            assert!(!format!("{cause:?}").contains(TEST_TOKEN));
        }
    }

    #[tokio::test]
    async fn api_description_cannot_expose_the_token() {
        for secret in [
            TEST_TOKEN.to_owned(),
            TEST_TOKEN.replace(':', "%3A"),
            TEST_TOKEN.replace(':', "%3a"),
        ] {
            let description = format!("Request failed: https://api.telegram.org/bot{secret}/getMe");

            let server = MockServer::start(vec![MockReply::error(
                StatusCode::UNAUTHORIZED,
                401,
                &description,
            )])
            .await;

            let telegram = server.telegram();

            let error = telegram.me().await.unwrap_err();

            assert!(is_unauthorized(&error));

            for representation in [
                error.to_string(),
                format!("{error:#}"),
                format!("{error:?}"),
            ] {
                assert!(!representation.contains(TEST_TOKEN));
                assert!(!representation.contains(&secret));
                assert!(!representation.contains("ABC_def-123XYZ"));
                assert!(!representation.contains("/bot"));
            }
        }
    }

    #[test]
    fn escape_encodes_html_special_characters() {
        assert_eq!(
            escape(r#"Hola & <mundo> "prueba" 😊"#),
            "Hola &amp; &lt;mundo&gt; &quot;prueba&quot; 😊"
        );

        assert_eq!(escape(""), "");
        assert_eq!(escape("áéíóú ñ"), "áéíóú ñ");
        assert_eq!(escape("A & B"), "A &amp; B");
        assert_eq!(escape("&amp;"), "&amp;amp;");
    }
}

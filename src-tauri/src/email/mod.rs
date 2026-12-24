//! Correo: una interfaz común para Gmail y Outlook.

pub mod gmail;
pub mod outlook;

use crate::oauth::TokenSource;
use crate::protocol::EmailProviderKind;
use anyhow::Result;
use async_trait::async_trait;
use chrono::{DateTime, Utc};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// Los cuerpos más largos se recortan: al modelo le basta con el principio.
pub const MAX_BODY_CHARS: usize = 12_000;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EmailMessage {
    /// Identificador del proveedor.
    pub id: String,
    pub thread_id: String,
    pub from_name: String,
    pub from_email: String,
    /// Dirección a la que hay que responder (`Reply-To` o el remitente).
    pub reply_to: String,
    pub to: Vec<String>,
    pub subject: String,
    /// Texto sin HTML.
    pub body: String,
    pub received_at: DateTime<Utc>,
    /// Cabecera `Message-ID`, necesaria para responder dentro del hilo.
    pub message_id_header: String,
    pub from_me: bool,
    /// Lista de correo o envío masivo (`List-Unsubscribe`, `Precedence: bulk`).
    pub bulk: bool,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct SyncBatch {
    pub messages: Vec<EmailMessage>,
    /// Punto desde el que seguir la próxima vez.
    pub cursor: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct OutgoingEmail {
    pub to: String,
    pub subject: String,
    pub body: String,
    /// Mensaje al que se responde, si es una respuesta.
    pub reply_to: Option<EmailMessage>,
}

#[async_trait]
pub trait EmailProvider: Send + Sync {
    fn kind(&self) -> EmailProviderKind;
    /// Dirección de la cuenta conectada.
    async fn address(&self) -> Result<String>;
    /// Mensajes nuevos desde `cursor`. Sin cursor, los de los últimos 3 días.
    /// Si el proveedor ya no reconoce el cursor, empieza de nuevo sin fallar.
    async fn sync(&self, cursor: Option<&str>) -> Result<SyncBatch>;
    /// Hilo completo, del mensaje más antiguo al más reciente.
    async fn thread(&self, thread_id: &str) -> Result<Vec<EmailMessage>>;
    async fn search(&self, query: &str, limit: u32) -> Result<Vec<EmailMessage>>;
    async fn create_draft(&self, email: &OutgoingEmail) -> Result<()>;
    async fn send(&self, email: &OutgoingEmail) -> Result<()>;
}

pub fn provider(
    kind: EmailProviderKind,
    http: reqwest::Client,
    tokens: Arc<dyn TokenSource>,
) -> Arc<dyn EmailProvider> {
    match kind {
        EmailProviderKind::Gmail => Arc::new(gmail::Gmail::new(http, tokens)),
        EmailProviderKind::Outlook => Arc::new(outlook::Outlook::new(http, tokens)),
    }
}

/// Convierte HTML en texto legible: sin estilos, guiones ni etiquetas.
pub fn html_to_text(html: &str) -> String {
    let mut text = String::with_capacity(html.len() / 2);
    let mut rest = html;
    while let Some(start) = rest.find('<') {
        text.push_str(&rest[..start]);
        rest = &rest[start..];
        if rest.starts_with("<!--") {
            rest = rest.find("-->").map_or("", |end| &rest[end + 3..]);
            continue;
        }
        let Some(end) = rest.find('>') else {
            rest = "";
            break;
        };
        let name: String = rest[1..end]
            .trim_start_matches('/')
            .chars()
            .take_while(char::is_ascii_alphanumeric)
            .collect::<String>()
            .to_ascii_lowercase();
        let opening = !rest.starts_with("</");
        rest = &rest[end + 1..];
        match name.as_str() {
            "script" | "style" | "head" | "title" if opening => {
                let closing = format!("</{name}");
                // `to_ascii_lowercase` conserva las posiciones de los bytes.
                rest = match rest.to_ascii_lowercase().find(&closing) {
                    Some(at) => rest[at..].find('>').map_or("", |end| &rest[at + end + 1..]),
                    None => "",
                };
            }
            "br" | "p" | "div" | "tr" | "li" | "h1" | "h2" | "h3" | "h4" | "blockquote" => {
                text.push('\n')
            }
            "td" | "th" => text.push(' '),
            _ => {}
        }
    }
    text.push_str(rest);
    tidy(&decode_entities(&text))
}

pub(crate) fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let entity = rest[1..].find(';').filter(|end| *end <= 10).map(|end| &rest[1..=end]);
        let decoded = entity.and_then(|name| match name {
            "amp" => Some('&'),
            "lt" => Some('<'),
            "gt" => Some('>'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            "nbsp" => Some(' '),
            "euro" => Some('€'),
            "aacute" => Some('á'),
            "eacute" => Some('é'),
            "iacute" => Some('í'),
            "oacute" => Some('ó'),
            "uacute" => Some('ú'),
            "ntilde" => Some('ñ'),
            "iquest" => Some('¿'),
            "iexcl" => Some('¡'),
            _ => {
                let number = name.strip_prefix('#')?;
                let code = match number.strip_prefix(['x', 'X']) {
                    Some(hex) => u32::from_str_radix(hex, 16).ok()?,
                    None => number.parse().ok()?,
                };
                char::from_u32(code)
            }
        });
        match (decoded, entity) {
            (Some(character), Some(name)) => {
                out.push(character);
                rest = &rest[name.len() + 2..];
            }
            _ => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

/// Junta espacios, deja como mucho una línea en blanco seguida y recorta.
pub fn tidy(text: &str) -> String {
    let mut out = String::new();
    let mut blanks = 0;
    for line in text.lines() {
        let line = line.split_whitespace().collect::<Vec<_>>().join(" ");
        if line.is_empty() {
            blanks += 1;
            continue;
        }
        if !out.is_empty() {
            out.push_str(if blanks > 0 { "\n\n" } else { "\n" });
        }
        out.push_str(&line);
        blanks = 0;
    }
    out.chars().take(MAX_BODY_CHARS).collect()
}

/// Asunto de una respuesta, sin acumular «Re: Re:».
pub fn reply_subject(subject: &str) -> String {
    let lower = subject.trim_start().to_ascii_lowercase();
    if lower.starts_with("re:") || lower.starts_with("rv:") {
        subject.trim().to_string()
    } else {
        format!("Re: {}", subject.trim())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn html_becomes_readable_text() {
        let html = "<html><head><title>x</title><style>p{color:red}</style></head><body>\
                    <p>Hola&nbsp;Ana,</p><!-- oculto --><p>Son 20&euro; &#x2713; &amp;lt;</p>\
                    <script>alert('<p>')</script>Adi&oacute;s<br>Luis & Cía</body></html>";
        assert_eq!(html_to_text(html), "Hola Ana,\n\nSon 20€ ✓ &lt;\nAdiós\nLuis & Cía");
        assert_eq!(html_to_text("a < b"), "a");
        assert_eq!(html_to_text("roto <style>p{"), "roto");
    }

    #[test]
    fn reply_subjects_do_not_pile_up() {
        assert_eq!(reply_subject("Presupuesto"), "Re: Presupuesto");
        assert_eq!(reply_subject("RE: Presupuesto"), "RE: Presupuesto");
    }
}

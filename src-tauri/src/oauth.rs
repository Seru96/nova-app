//! OAuth 2.0 con PKCE en el navegador del sistema y redirección a `localhost`.

use crate::protocol::EmailProviderKind;
use crate::secrets::Secrets;
use crate::settings::WatcherSettings;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use base64::Engine;
use serde::Deserialize;
use sha2::{Digest, Sha256};
use std::sync::Arc;
use std::time::{Duration, Instant};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Mutex;
use url::Url;

/// Tiempo que tiene el usuario para iniciar sesión.
const LOGIN_TIMEOUT: Duration = Duration::from_secs(600);

#[async_trait]
pub trait TokenSource: Send + Sync {
    /// Token de acceso vigente.
    async fn access_token(&self) -> Result<String>;
    /// Descarta el token actual cuando el servidor lo rechaza.
    async fn invalidate(&self);
}

#[derive(Debug, Clone)]
pub struct OAuthConfig {
    pub auth_url: String,
    pub token_url: String,
    pub client_id: String,
    /// Google lo exige también en apps de escritorio. No es confidencial.
    pub client_secret: Option<String>,
    pub scopes: &'static str,
    pub extra: &'static [(&'static str, &'static str)],
    /// Google admite `127.0.0.1`; Microsoft registra `localhost`.
    pub redirect_host: &'static str,
}

impl OAuthConfig {
    pub fn for_provider(
        kind: EmailProviderKind,
        settings: &WatcherSettings,
        google_secret: Option<String>,
    ) -> Result<Self> {
        let (client_id, name) = match kind {
            EmailProviderKind::Gmail => (settings.gmail_client_id.trim(), "Google"),
            EmailProviderKind::Outlook => (settings.outlook_client_id.trim(), "Microsoft"),
        };
        if client_id.is_empty() {
            bail!("Falta el ID de cliente de {name}. Añádelo en Ajustes › Correo.");
        }
        let client_id = client_id.to_string();
        Ok(match kind {
            EmailProviderKind::Gmail => Self {
                auth_url: "https://accounts.google.com/o/oauth2/v2/auth".into(),
                token_url: "https://oauth2.googleapis.com/token".into(),
                client_id,
                client_secret: google_secret.filter(|secret| !secret.is_empty()),
                scopes: "https://www.googleapis.com/auth/gmail.readonly https://www.googleapis.com/auth/gmail.compose",
                extra: &[("access_type", "offline"), ("prompt", "consent select_account")],
                redirect_host: "127.0.0.1",
            },
            EmailProviderKind::Outlook => {
                let tenant = settings.outlook_tenant.trim();
                let tenant = if tenant.is_empty() { "common" } else { tenant };
                if !tenant.chars().all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '.') {
                    bail!("El inquilino de Microsoft no es válido.");
                }
                Self {
                    auth_url: format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/authorize"),
                    token_url: format!("https://login.microsoftonline.com/{tenant}/oauth2/v2.0/token"),
                    client_id,
                    client_secret: None,
                    scopes: "offline_access https://graph.microsoft.com/User.Read https://graph.microsoft.com/Mail.ReadWrite https://graph.microsoft.com/Mail.Send",
                    extra: &[("prompt", "select_account")],
                    redirect_host: "localhost",
                }
            }
        })
    }
}

#[derive(Debug, Clone, Deserialize)]
pub struct Tokens {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default = "default_expiry")]
    pub expires_in: u64,
}

fn default_expiry() -> u64 {
    3000
}

/// Un inicio de sesión en marcha: hay que abrir `url` y esperar a `finish`.
pub struct Login {
    pub url: Url,
    config: OAuthConfig,
    listener: TcpListener,
    redirect: String,
    verifier: String,
    state: String,
}

fn random_token() -> String {
    URL_SAFE_NO_PAD.encode(rand::random::<[u8; 32]>())
}

pub fn challenge(verifier: &str) -> String {
    URL_SAFE_NO_PAD.encode(Sha256::digest(verifier.as_bytes()))
}

impl Login {
    pub async fn start(config: OAuthConfig) -> Result<Self> {
        let listener = TcpListener::bind(("127.0.0.1", 0)).await?;
        let port = listener.local_addr()?.port();
        let redirect = format!("http://{}:{port}", config.redirect_host);
        let (verifier, state) = (random_token(), random_token());
        let mut url = Url::parse(&config.auth_url)?;
        url.query_pairs_mut()
            .append_pair("client_id", &config.client_id)
            .append_pair("response_type", "code")
            .append_pair("redirect_uri", &redirect)
            .append_pair("scope", config.scopes)
            .append_pair("state", &state)
            .append_pair("code_challenge", &challenge(&verifier))
            .append_pair("code_challenge_method", "S256")
            .extend_pairs(config.extra);
        Ok(Self { url, config, listener, redirect, verifier, state })
    }

    /// Espera la vuelta del navegador y canjea el código.
    pub async fn finish(self, http: &reqwest::Client) -> Result<Tokens> {
        let code = tokio::time::timeout(LOGIN_TIMEOUT, self.wait_for_code())
            .await
            .context("Nadie completó el inicio de sesión en 10 minutos.")??;
        let tokens = exchange(
            http,
            &self.config,
            &[
                ("grant_type", "authorization_code"),
                ("code", &code),
                ("redirect_uri", &self.redirect),
                ("code_verifier", &self.verifier),
            ],
        )
        .await?;
        if tokens.refresh_token.is_none() {
            bail!("El proveedor no ha dado permiso permanente. Vuelve a conectar la cuenta.");
        }
        Ok(tokens)
    }

    async fn wait_for_code(&self) -> Result<String> {
        loop {
            let (mut stream, _) = self.listener.accept().await?;
            let read = tokio::time::timeout(Duration::from_secs(5), read_target(&mut stream)).await;
            let Ok(Ok(target)) = read else { continue };
            let Ok(url) = Url::parse("http://localhost").and_then(|base| base.join(&target)) else {
                continue;
            };
            let param = |name: &str| {
                url.query_pairs().find(|(key, _)| key == name).map(|(_, value)| value.into_owned())
            };
            // Cualquier otra página abierta podría llamar a este puerto: sin el
            // `state` de esta sesión la petición se ignora.
            if param("state").as_deref() != Some(self.state.as_str()) {
                respond(&mut stream, "404 Not Found", "Nada que ver aquí.").await;
                continue;
            }
            if let Some(code) = param("code") {
                respond(&mut stream, "200 OK", "Cuenta conectada. Ya puedes volver a Nova.").await;
                return Ok(code);
            }
            let reason = param("error_description").or(param("error")).unwrap_or_default();
            respond(&mut stream, "200 OK", "No se ha conectado la cuenta. Vuelve a Nova.").await;
            bail!("El proveedor ha rechazado el acceso: {reason}");
        }
    }
}

async fn read_target(stream: &mut TcpStream) -> Result<String> {
    let mut buffer = Vec::new();
    let mut chunk = [0_u8; 2048];
    while !buffer.windows(4).any(|window| window == b"\r\n\r\n") {
        let read = stream.read(&mut chunk).await?;
        if read == 0 || buffer.len() > 32_768 {
            break;
        }
        buffer.extend_from_slice(&chunk[..read]);
    }
    let text = String::from_utf8_lossy(&buffer);
    let mut line = text.lines().next().unwrap_or_default().split(' ');
    match (line.next(), line.next()) {
        (Some("GET"), Some(target)) => Ok(target.to_string()),
        _ => bail!("petición no reconocida"),
    }
}

async fn respond(stream: &mut TcpStream, status: &str, message: &str) {
    let page = format!(
        "<!doctype html><meta charset=utf-8><title>Nova</title>\
         <body style='font:18px system-ui;display:grid;place-items:center;height:90vh'><p>{message}</p>"
    );
    let response = format!(
        "HTTP/1.1 {status}\r\nContent-Type: text/html; charset=utf-8\r\nContent-Length: {}\r\n\
         Referrer-Policy: no-referrer\r\nConnection: close\r\n\r\n{page}",
        page.len()
    );
    // Si el navegador ya ha cerrado, el inicio de sesión sigue siendo válido.
    let _ = stream.write_all(response.as_bytes()).await;
    let _ = stream.shutdown().await;
}

async fn exchange(
    http: &reqwest::Client,
    config: &OAuthConfig,
    fields: &[(&str, &str)],
) -> Result<Tokens> {
    let mut form = fields.to_vec();
    form.push(("client_id", &config.client_id));
    if let Some(secret) = &config.client_secret {
        form.push(("client_secret", secret));
    }
    let response = http.post(&config.token_url).form(&form).send().await?;
    let status = response.status();
    let body: serde_json::Value = response.json().await.unwrap_or_default();
    if !status.is_success() {
        let code = body["error"].as_str().unwrap_or("error desconocido");
        if code == "invalid_grant" {
            bail!("El permiso ha caducado o se ha retirado. Vuelve a conectar la cuenta.");
        }
        let detail = body["error_description"].as_str().unwrap_or(code);
        bail!("El proveedor ha rechazado las credenciales ({status}): {detail}");
    }
    serde_json::from_value(body).context("respuesta de OAuth inesperada")
}

pub fn secret_name(account_id: &str) -> String {
    format!("oauth_{account_id}")
}

/// Mantiene vigente el token de una cuenta a partir del llavero.
pub struct AccountTokens {
    http: reqwest::Client,
    config: OAuthConfig,
    secrets: Arc<Secrets>,
    secret: String,
    current: Mutex<Option<(String, Instant)>>,
}

impl AccountTokens {
    pub fn new(
        http: reqwest::Client,
        config: OAuthConfig,
        secrets: Arc<Secrets>,
        account_id: &str,
    ) -> Self {
        Self { http, config, secrets, secret: secret_name(account_id), current: Mutex::default() }
    }
}

#[async_trait]
impl TokenSource for AccountTokens {
    async fn access_token(&self) -> Result<String> {
        let mut current = self.current.lock().await;
        if let Some((token, expires)) = current.as_ref() {
            if Instant::now() < *expires {
                return Ok(token.clone());
            }
        }
        let refresh = self
            .secrets
            .get(&self.secret)?
            .context("Falta el permiso de esta cuenta. Vuelve a conectarla.")?;
        let tokens = exchange(
            &self.http,
            &self.config,
            &[("grant_type", "refresh_token"), ("refresh_token", &refresh)],
        )
        .await?;
        // Microsoft entrega un refresh token nuevo en cada renovación.
        if let Some(rotated) = tokens.refresh_token.filter(|new| *new != refresh) {
            self.secrets.set(&self.secret, &rotated)?;
        }
        let lifetime = Duration::from_secs(tokens.expires_in.saturating_sub(120).max(30));
        *current = Some((tokens.access_token.clone(), Instant::now() + lifetime));
        Ok(tokens.access_token)
    }

    async fn invalidate(&self) {
        *self.current.lock().await = None;
    }
}

/// Token fijo: el recién obtenido al conectar una cuenta, o el de una prueba.
pub struct FixedToken(pub String);

#[async_trait]
impl TokenSource for FixedToken {
    async fn access_token(&self) -> Result<String> {
        Ok(self.0.clone())
    }
    async fn invalidate(&self) {}
}

#[cfg(test)]
mod tests {
    use super::*;
    use axum::{routing::post, Form, Json, Router};
    use std::collections::HashMap;

    #[test]
    fn pkce_matches_the_rfc_example() {
        assert_eq!(
            challenge("dBjftJeZ4CVP-mB92K27uhbUJU1p1r_wW1gFWFOEjXk"),
            "E9Melhoa2OwvFrEMTJguCHaoeK1t8URWbuGJSstw-cM"
        );
    }

    async fn token_server() -> String {
        let app = Router::new().route(
            "/token",
            post(|Form(form): Form<HashMap<String, String>>| async move {
                assert_eq!(form["client_id"], "cliente");
                if form["grant_type"] == "authorization_code" {
                    assert_eq!(form["code"], "abc");
                    assert!(form["code_verifier"].len() >= 43);
                }
                Json(serde_json::json!({
                    "access_token": "acceso", "refresh_token": "rotado", "expires_in": 3600
                }))
            }),
        );
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/token", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        url
    }

    async fn config() -> OAuthConfig {
        OAuthConfig {
            auth_url: "https://login.test/auth".into(),
            token_url: token_server().await,
            client_id: "cliente".into(),
            client_secret: None,
            scopes: "correo",
            extra: &[],
            redirect_host: "127.0.0.1",
        }
    }

    #[tokio::test]
    async fn login_ignores_requests_without_the_right_state() {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let login = Login::start(config().await).await.unwrap();
        let params: HashMap<_, _> = login.url.query_pairs().into_owned().collect();
        let (redirect, state) = (params["redirect_uri"].clone(), params["state"].clone());
        let browser = http.clone();
        let visit = tokio::spawn(async move {
            let forged = browser.get(format!("{redirect}/?code=robado&state=x")).send().await.unwrap();
            assert_eq!(forged.status(), 404);
            let real = browser.get(format!("{redirect}/?code=abc&state={state}")).send().await.unwrap();
            assert_eq!(real.status(), 200);
        });
        let tokens = login.finish(&http).await.unwrap();
        visit.await.unwrap();
        assert_eq!(tokens.access_token, "acceso");
    }

    #[tokio::test]
    async fn rotated_refresh_tokens_are_saved() {
        let secrets = Arc::new(Secrets::in_memory());
        secrets.set(&secret_name("c1"), "viejo").unwrap();
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        let tokens = AccountTokens::new(http, config().await, Arc::clone(&secrets), "c1");
        assert_eq!(tokens.access_token().await.unwrap(), "acceso");
        assert_eq!(secrets.get(&secret_name("c1")).unwrap().as_deref(), Some("rotado"));
    }
}

use crate::{
    cloud_engines::SseDecoder,
    device_cloud::{CONNECTION, INVALID, LIMIT},
    engine::{GenerateRequest, Span, TokenSink},
    protocol::Role,
    secrets::Secrets,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use base64::{engine::general_purpose::URL_SAFE_NO_PAD as B64, Engine};
use chrono::Utc;
use futures_util::StreamExt;
use jsonwebtoken::{decode, decode_header, jwk::JwkSet, Algorithm, DecodingKey, Validation};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    collections::HashMap,
    future::Future,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc, Mutex,
    },
    time::Duration,
};
use tokio::{
    io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader},
    net::TcpListener,
    time::timeout,
};
use tokio_util::sync::CancellationToken;
use url::Url;

const ISSUER: &str = "https://auth.openai.com";
pub const API: &str = "https://api.openai.com/v1";
const SESSION: &str = "device_chatgpt_session";
const CLIENT: &str = "device_chatgpt_client";
const SUBJECT: &str = "device_chatgpt_subject";
const HOST: &str = "ext_agent_host_id";
const DENIED: &str = "No has autorizado el uso de tu plan. Actívalo en Ajustes o añade una clave de OpenAI.";
const BAD_ID: &str = "No se pudo verificar tu cuenta de ChatGPT.";
const CANCEL: &str = "Has cancelado el inicio de sesión.";
const USAGE: &str =
    "Has alcanzado el límite de tu plan de ChatGPT o el de Nova. Gestiona tu uso en https://chatgpt.com/settings/usage";

#[derive(Clone, Serialize, Deserialize)]
pub struct Model {
    pub slug: String,
    pub display_name: String,
    visibility: String,
}

#[derive(Clone, Serialize, Deserialize)]
struct Identity {
    sub: String,
    email: Option<String>,
    nonce: String,
}

#[derive(Serialize, Deserialize)]
struct Session {
    identity: Identity,
    id_token: String,
    access_token: String,
    refresh_token: String,
    scope: String,
    expires: i64,
    models: Vec<Model>,
}

impl Session {
    fn enabled(&self) -> bool {
        self.scope.split_whitespace().any(|s| s == "chatgpt.tokens.use.direct")
    }
}

#[derive(Deserialize)]
struct Tokens {
    access_token: String,
    #[serde(default)]
    refresh_token: String,
    id_token: Option<String>,
    scope: Option<String>,
    expires_in: Option<i64>,
}

#[derive(Default, Serialize)]
pub struct Account {
    pub email: Option<String>,
    pub enabled: bool,
    pub paused: bool,
    pub models: Vec<Model>,
}

pub struct ChatGpt {
    secrets: Arc<Secrets>,
    auth: String,
    api: String,
    http: reqwest::Client,
    operation: tokio::sync::Mutex<()>,
    paused: AtomicBool,
    storage: Mutex<()>,
    pending: Mutex<Option<CancellationToken>>,
}

fn random() -> String {
    B64.encode(rand::random::<[u8; 32]>())
}

fn failure(status: u16, body: &Value, paused: &AtomicBool) -> anyhow::Error {
    let code = body
        .pointer("/response/error/code")
        .or_else(|| body.pointer("/error/code"))
        .or_else(|| body.get("code"))
        .and_then(Value::as_str);
    anyhow!(match code {
        Some("subscription_sharing_usage_limit_exceeded") => {
            paused.store(true, Ordering::Relaxed);
            USAGE
        }
        Some("subscription_sharing_usage_unavailable") =>
            "No se pudo consultar tu uso de ChatGPT. Vuelve a intentarlo más tarde.",
        Some("subscription_sharing_user_not_eligible") =>
            "Tu cuenta o espacio de trabajo no permite usar el plan de ChatGPT en Nova.",
        _ if status == 401 => INVALID,
        _ if status == 429 => LIMIT,
        _ if status == 403 => DENIED,
        _ => "ChatGPT no pudo completar la petición. Revisa el modelo en Ajustes.",
    })
}

impl ChatGpt {
    pub fn new(secrets: Arc<Secrets>, auth: &str, api: &str) -> Result<Self> {
        Ok(Self {
            secrets,
            auth: auth.into(),
            api: api.into(),
            http: reqwest::Client::builder()
                .redirect(reqwest::redirect::Policy::none())
                .connect_timeout(Duration::from_secs(15))
                .read_timeout(Duration::from_secs(120))
                .build()?,
            operation: Default::default(),
            paused: AtomicBool::new(false),
            storage: Default::default(),
            pending: Default::default(),
        })
    }

    pub fn production(secrets: Arc<Secrets>) -> Result<Self> {
        Self::new(secrets, ISSUER, API)
    }

    fn session(&self) -> Result<Option<Session>> {
        let _guard = self.storage.lock().unwrap();
        self.secrets.get(SESSION)?.map(|s| serde_json::from_str(&s).map_err(|_| anyhow!(INVALID))).transpose()
    }

    fn save(&self, session: &Session) -> Result<()> {
        let _guard = self.storage.lock().unwrap();
        self.secrets.set(SESSION, &serde_json::to_string(session)?)
    }

    fn clear(&self) -> Result<()> {
        let _guard = self.storage.lock().unwrap();
        self.secrets.delete(SESSION)
    }

    pub fn account(&self) -> Result<Account> {
        Ok(match self.session()? {
            Some(s) => Account {
                enabled: s.enabled(),
                paused: self.paused.load(Ordering::Relaxed),
                email: Some(s.identity.email.unwrap_or_else(|| "Cuenta de ChatGPT".into())),
                models: s.models,
            },
            None => Account::default(),
        })
    }

    pub fn cancel(&self) {
        if let Some(token) = self.pending.lock().unwrap().as_ref() {
            token.cancel();
        }
    }

    pub async fn login<F: Future<Output = Result<()>>>(&self, open: impl FnOnce(String) -> F) -> Result<()> {
        let _guard = self.operation.try_lock().context("Ya hay una operación de ChatGPT en curso.")?;
        let cancel = CancellationToken::new();
        *self.pending.lock().unwrap() = Some(cancel.clone());
        let result = tokio::select! {
            _ = cancel.cancelled() => Err(anyhow!(CANCEL)),
            value = timeout(Duration::from_secs(300), self.authorize(open,random())) => value.unwrap_or_else(|_| Err(anyhow!("Se agotó el tiempo para iniciar sesión. Vuelve a intentarlo."))),
        };
        self.pending.lock().unwrap().take();
        result
    }

    async fn authorize<F: Future<Output = Result<()>>>(
        &self,
        open: impl FnOnce(String) -> F,
        nonce: String,
    ) -> Result<()> {
        let host = match self.secrets.get(HOST)? {
            Some(id) => id,
            None => {
                let id = uuid::Uuid::new_v4().urn().to_string();
                self.secrets.set(HOST, &id)?;
                id
            }
        };
        let listener = TcpListener::bind("127.0.0.1:0").await.context("No se pudo iniciar la conexión local.")?;
        let redirect = format!("http://{}/auth/callback", listener.local_addr()?);
        let (state, verifier) = (random(), random());
        let challenge = B64.encode(Sha256::digest(verifier.as_bytes()));
        let client = self.secrets.get(CLIENT)?;
        let previous = self.session()?;
        let mut url = Url::parse(&format!("{}/api/accounts/authorize", self.auth))?;
        url.query_pairs_mut().extend_pairs([
            ("response_type", "code"),
            ("code_challenge_method", "S256"),
            ("code_challenge", &challenge),
            ("state", &state),
            ("nonce", &nonce),
            ("resource", API),
            ("redirect_uri", &redirect),
            ("scope", "openid profile email offline_access resource.invoke chatgpt.tokens.use.direct"),
            ("ext_agent_host_id", &host),
            ("client_id", client.as_deref().unwrap_or("dynamic_agent_client")),
        ]);
        if client.is_none() {
            url.query_pairs_mut().append_pair("agent_name_hint", "Nova");
        } else if let Some(old) = &previous {
            url.query_pairs_mut().append_pair("id_token_hint", &old.id_token);
            if !old.enabled() {
                url.query_pairs_mut().append_pair("prompt", "consent");
            }
        }
        open(url.into()).await?;
        let params = callback(listener, &state).await?;
        let code = params.get("code").filter(|c| !c.is_empty()).context(BAD_ID)?;
        let issued = params.get("client_id").or(client.as_ref()).context(BAD_ID)?;
        ensure!(
            issued.starts_with("oaiapp_") && issued.len() > 7 && client.as_ref().is_none_or(|id| id == issued),
            BAD_ID
        );
        if client.is_none() {
            self.secrets.set(CLIENT, issued)?;
        }
        let tokens = self
            .exchange(
                &[
                    ("grant_type", "authorization_code"),
                    ("code", code),
                    ("client_id", issued),
                    ("code_verifier", &verifier),
                    ("redirect_uri", &redirect),
                    ("resource", API),
                ],
                false,
            )
            .await?;
        let id_token = tokens.id_token.context(BAD_ID)?;
        let identity = self.verify(&id_token, issued, &nonce).await?;
        ensure!(previous.is_none_or(|s| s.identity.sub == identity.sub), BAD_ID);
        match self.secrets.get(SUBJECT)? {
            Some(subject) if subject != identity.sub => {
                // Cada cuenta lleva su propio registro: la siguiente vez se crea uno nuevo.
                self.secrets.delete(CLIENT)?;
                self.secrets.delete(SUBJECT)?;
                bail!("Has entrado con otra cuenta de ChatGPT. Pulsa otra vez «Continuar con ChatGPT» para usarla.");
            }
            Some(_) => {}
            None => self.secrets.set(SUBJECT, &identity.sub)?,
        }
        let session = Session {
            identity,
            id_token,
            access_token: tokens.access_token,
            refresh_token: tokens.refresh_token,
            expires: Utc::now().timestamp() + tokens.expires_in.unwrap_or(3600),
            scope: tokens.scope.unwrap_or_default(),
            models: vec![],
        };
        self.save(&session)?;
        ensure!(session.enabled(), DENIED);
        Ok(())
    }

    async fn verify(&self, token: &str, client: &str, nonce: &str) -> Result<Identity> {
        let header = decode_header(token).map_err(|_| anyhow!(BAD_ID))?;
        ensure!(header.alg == Algorithm::RS256, BAD_ID);
        let keys: JwkSet = self
            .http
            .get(format!("{}/.well-known/jwks.json", self.auth))
            .send()
            .await
            .map_err(|_| anyhow!(CONNECTION))?
            .error_for_status()
            .map_err(|_| anyhow!(BAD_ID))?
            .json()
            .await
            .map_err(|_| anyhow!(BAD_ID))?;
        let jwk = keys.find(&header.kid.context(BAD_ID)?).context(BAD_ID)?;
        let key = DecodingKey::from_jwk(jwk).map_err(|_| anyhow!(BAD_ID))?;
        let mut validation = Validation::new(Algorithm::RS256);
        validation.set_issuer(&[ISSUER]);
        validation.set_audience(&[client]);
        validation.set_required_spec_claims(&["iss", "aud", "sub", "exp"]);
        validation.leeway = 0;
        let identity = decode::<Identity>(token, &key, &validation).map_err(|_| anyhow!(BAD_ID))?.claims;
        ensure!(identity.nonce == nonce && !identity.sub.is_empty(), BAD_ID);
        Ok(identity)
    }

    async fn exchange(&self, form: &[(&str, &str)], refresh: bool) -> Result<Tokens> {
        let response = self
            .http
            .post(format!("{}/api/accounts/oauth/token", self.auth))
            .form(form)
            .send()
            .await
            .map_err(|_| anyhow!(CONNECTION))?;
        let ok = response.status().is_success();
        let body: Value = response.json().await.map_err(|_| anyhow!(CONNECTION))?;
        if !ok {
            let code = body["error"].as_str().or_else(|| body["error"]["code"].as_str());
            if refresh
                && matches!(
                    code,
                    Some(
                        "invalid_grant"
                            | "invalid_refresh_token"
                            | "token_expired"
                            | "refresh_token_expired"
                            | "refresh_token_invalidated"
                            | "refresh_token_reused"
                    )
                )
            {
                self.clear()?;
                bail!(INVALID);
            }
            bail!("No se pudo autorizar ChatGPT. Vuelve a intentarlo en Ajustes.");
        }
        serde_json::from_value(body).map_err(|_| anyhow!(BAD_ID))
    }

    async fn access(&self) -> Result<Session> {
        let mut session = self.session()?.context(INVALID)?;
        ensure!(session.enabled(), DENIED);
        if session.expires <= Utc::now().timestamp() + 60 {
            let client = self.secrets.get(CLIENT)?.context(INVALID)?;
            let tokens = self
                .exchange(
                    &[
                        ("grant_type", "refresh_token"),
                        ("client_id", &client),
                        ("refresh_token", &session.refresh_token),
                        ("resource", API),
                    ],
                    true,
                )
                .await?;
            ensure!(!tokens.refresh_token.is_empty(), INVALID);
            session.refresh_token = tokens.refresh_token;
            session.access_token = tokens.access_token;
            session.expires = Utc::now().timestamp() + tokens.expires_in.unwrap_or(3600);
            if let Some(scope) = tokens.scope {
                session.scope = scope;
            }
            self.save(&session)?;
            ensure!(session.enabled(), DENIED);
        }
        Ok(session)
    }

    async fn ready(&self, reload: bool) -> Result<Session> {
        let _guard = self.operation.lock().await;
        let mut s = self.access().await?;
        if reload || s.models.is_empty() {
            let response = self
                .http
                .get(format!("{}/models", self.api))
                .bearer_auth(&s.access_token)
                .send()
                .await
                .map_err(|_| anyhow!(CONNECTION))?;
            let status = response.status();
            let body: Value = response.json().await.unwrap_or_default();
            if !status.is_success() {
                return Err(failure(status.as_u16(), &body, &self.paused));
            }
            s.models = body["models"]
                .as_array()
                .context(CONNECTION)?
                .iter()
                .filter(|m| m["visibility"] == "list")
                .map(|m| serde_json::from_value(m.clone()))
                .collect::<std::result::Result<_, _>>()
                .map_err(|_| anyhow!(CONNECTION))?;
            self.save(&s)?;
            ensure!(!s.models.is_empty(), "Tu cuenta de ChatGPT no tiene modelos disponibles.");
        }
        Ok(s)
    }

    pub async fn models(&self) -> Result<Vec<Model>> {
        let models = self.ready(true).await?.models;
        self.paused.store(false, Ordering::Relaxed);
        Ok(models)
    }

    pub async fn generate(self: &Arc<Self>, model: String, request: GenerateRequest, sink: TokenSink) -> Result<()> {
        ensure!(!self.paused.load(Ordering::Relaxed), USAGE);
        // Si se cancela la respuesta, la renovación debe terminar de guardar el token rotado.
        let this = self.clone();
        let s = tokio::spawn(async move { this.ready(false).await }).await.map_err(|_| anyhow!(CONNECTION))??;
        let selected = s.models.iter().find(|m| m.slug == model).unwrap_or(&s.models[0]);
        let input: Vec<_> = request
            .messages
            .iter()
            .map(|m| json!({"role":if m.role==Role::Assistant {"assistant"} else {"user"},"content":m.text}))
            .collect();
        let response = self
            .http
            .post(format!("{}/responses", self.api))
            .bearer_auth(s.access_token)
            .json(
                &json!({"model":selected.slug,"store":false,"stream":true,"instructions":request.system,"input":input}),
            )
            .send()
            .await
            .map_err(|_| anyhow!(CONNECTION))?;
        let status = response.status();
        if !status.is_success() {
            return Err(failure(status.as_u16(), &response.json().await.unwrap_or_default(), &self.paused));
        }
        let mut stream = response.bytes_stream();
        let mut decoder = SseDecoder::default();
        let mut span = Span::default();
        while let Some(chunk) = stream.next().await {
            for data in decoder.push(&chunk.map_err(|_| anyhow!(CONNECTION))?) {
                let event: Value = serde_json::from_str(&data).map_err(|_| anyhow!(CONNECTION))?;
                match event["type"].as_str() {
                    Some("response.output_text.delta") => {
                        span.tick();
                        let _ = sink.send(event["delta"].as_str().context(CONNECTION)?.into());
                    }
                    Some("response.completed") => {
                        let usage = &event["response"]["usage"];
                        let thought = usage["output_tokens_details"]["reasoning_tokens"].as_u64().unwrap_or_default();
                        let tokens = usage["output_tokens"].as_u64().unwrap_or_default();
                        span.record(tokens.saturating_sub(thought), &request.meter);
                        return Ok(());
                    }
                    Some("response.failed" | "response.incomplete" | "error") => {
                        return Err(failure(200, &event, &self.paused))
                    }
                    _ => {}
                }
            }
        }
        bail!(CONNECTION)
    }

    pub async fn logout(&self) -> Result<()> {
        self.cancel();
        let _guard = self.operation.lock().await;
        let session = self.session();
        self.clear()?;
        if let Some(s) = session? {
            let client = self.secrets.get(CLIENT)?.context(INVALID)?;
            let result = self
                .http
                .post(format!("{}/api/accounts/oauth/revoke", self.auth))
                .form(&[
                    ("token", s.refresh_token.as_str()),
                    ("token_type_hint", "refresh_token"),
                    ("client_id", &client),
                ])
                .timeout(Duration::from_secs(15))
                .send()
                .await;
            ensure!(
                result.is_ok_and(|r| r.status() == 200),
                "Se ha cerrado la sesión aquí. Desconecta también Nova en los Ajustes de ChatGPT."
            );
        }
        Ok(())
    }
}

async fn callback(listener: TcpListener, state: &str) -> Result<HashMap<String, String>> {
    loop {
        let (mut socket, _) = listener.accept().await.context(CONNECTION)?;
        let mut line = String::new();
        let mut read = BufReader::new((&mut socket).take(16384));
        if !matches!(timeout(Duration::from_secs(2), read.read_line(&mut line)).await, Ok(Ok(_))) {
            continue;
        }
        let Some(query) = line.strip_prefix("GET /auth/callback?").and_then(|s| s.split_once(' ')).map(|p| p.0) else {
            continue;
        };
        let params: HashMap<_, _> = url::form_urlencoded::parse(query.as_bytes()).into_owned().collect();
        if params.get("state").map(String::as_str) != Some(state) {
            continue;
        }
        let _ = socket
            .write_all(b"HTTP/1.1 200 OK\r\nCache-Control: no-store\r\nConnection: close\r\n\r\nVuelve a Nova.")
            .await;
        ensure!(!params.contains_key("error"), CANCEL);
        return Ok(params);
    }
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;
    use crate::engine::EngineMessage;
    use axum::{
        http::StatusCode,
        routing::{get, post},
        Form, Json, Router,
    };
    use std::sync::atomic::AtomicUsize;
    use tokio::net::TcpStream;

    // Identidad ficticia firmada para el nonce «test». Solo se conserva la clave pública.
    const N:&str="ugx9dgQ7JAAZ5f4DauLV8u7WeJQQY3KsGx9wmWRmac3BXBMrTqR9ipTvKdT7VqdjcyYVlob5t7U4fcQCivphV2845PBTZHTMOxMWvxw2v4jIMSuA3zek7Wxj6nGIznHybk9SFpQ7ZY8rGx-ZdhQ86Gsi3qhT8UiDRYiLdlSgnyyi9qV3ves4QqiK71xbf42D0BNNMpBrwUG8BSpSC3v52DqIZyk1B1ZltqMAj0xA_z18j_TLG-wmxh6eFvn07xemXywYyvNSH4c7jTDERzUFBxoZErslE1J6UN6ybOjQja7laRqjy_VsaQ2s8C6o4pwFFjVrfbfPtBJ0E27xBPgkPQ";
    const ID:&str="eyJraWQiOiJ0ZXN0IiwiYWxnIjoiUlMyNTYifQ.eyJpc3MiOiJodHRwczovL2F1dGgub3BlbmFpLmNvbSIsImF1ZCI6Im9haWFwcF90ZXN0Iiwic3ViIjoidGVzdCIsIm5vbmNlIjoidGVzdCIsImV4cCI6NDEwMjQ0NDgwMCwiZW1haWwiOiJ0ZXN0QGV4YW1wbGUuaW52YWxpZCJ9.V6_lyfmESek2gYORpdDptYIRC-V91XxPneGjEEOAvrlPQfVUNbgApjvGtmp8O2uIgagsSMreiwA3aFfBQPrGDMHiz8HiS3PDI0E5x16UdPIsdZwO63DveEIXXlxDKbH_wKsoQRfv2dU2VKHS0Y6UHs_xMH2UEVc_7VkX9rkNtpjzYRSvMSpTyaDTtWKwgpr7w6zSHJTZxtC92gtuFeQhDSHh5O-WOw9FSOULpBXYVgPJwK1iHvnKEUuvu0x_-QAnsyDBthXyMb92rEBEvoTwZwgTMytk8QEv42svJ1AUFe2Neav3yBt3CwuFeKlD2ZxsOvndS8LcJny0ErDlZ4AQuw";
    const SCOPE: &str = "openid chatgpt.tokens.use.direct";

    async fn server(id: &'static str, scope: &'static str, end: &'static str) -> (Arc<ChatGpt>, Arc<AtomicUsize>) {
        let count = Arc::new(AtomicUsize::new(0));
        let calls = count.clone();
        let routes=Router::new()
            .route("/.well-known/jwks.json",get(||async{Json(json!({"keys":[{"kid":"test","kty":"RSA","alg":"RS256","e":"AQAB","n":N}]}))}))
            .route("/api/accounts/oauth/token",post(move |Form(form):Form<HashMap<String,String>>|{let calls=calls.clone(); async move{
                assert_eq!(form["client_id"],"oaiapp_test");
                assert_eq!(form["resource"],API);
                assert!(!form.contains_key("client_secret"));
                if form["grant_type"]=="refresh_token" {
                    assert!(!form.contains_key("scope"));
                    calls.fetch_add(1,Ordering::SeqCst);
                    if form["refresh_token"]!="first" {
                        return (StatusCode::BAD_REQUEST,Json(json!({"error":"refresh_token_reused"})));
                    }
                    return (StatusCode::OK,Json(json!({"access_token":"next","refresh_token":"second","expires_in":3600})));
                }
                assert_eq!(form["code"],"correct");
                assert!(form["redirect_uri"].starts_with("http://127.0.0.1:"));
                assert!(form["code_verifier"].len()>=43);
                (StatusCode::OK,Json(json!({"access_token":"access","refresh_token":"first","id_token":id,"scope":scope,"expires_in":1})))
            }}))
            .route("/models",get(|headers:axum::http::HeaderMap|async move{
                assert_eq!(headers["authorization"],"Bearer next");
                Json(json!({"models":[{"visibility":"hide"},{"visibility":"list","slug":"b","display_name":"B"},{"visibility":"list","slug":"a","display_name":"A"}]}))
            }))
            .route("/responses",post(move |Json(body):Json<Value>|async move{
                assert_eq!(body,json!({"model":"b","store":false,"stream":true,"instructions":"instrucciones","input":[{"role":"user","content":"hola"},{"role":"assistant","content":"sí"},{"role":"user","content":"sigue"}]}));
                format!("data: {{\"type\":\"response.output_text.delta\",\"delta\":\"hola\"}}\n\n{end}")
            }))
            .route("/api/accounts/oauth/revoke",post(|Form(form):Form<HashMap<String,String>>|async move{
                assert_eq!(form["token_type_hint"],"refresh_token");
                assert_eq!(form["token"],"second");
                assert_eq!(form["client_id"],"oaiapp_test");
                StatusCode::OK
            }));
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        let mut chat = ChatGpt::new(Arc::new(Secrets::in_memory()), &base, &base).unwrap();
        chat.http = reqwest::Client::builder().no_proxy().build().unwrap();
        (Arc::new(chat), count)
    }

    async fn browser(url: String) -> Result<()> {
        let url = Url::parse(&url)?;
        let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
        assert_eq!(params["client_id"], "dynamic_agent_client");
        assert_eq!(params["agent_name_hint"], "Nova");
        assert!(params["ext_agent_host_id"].starts_with("urn:uuid:"));
        assert_eq!(params["code_challenge_method"], "S256");
        let redirect = Url::parse(&params["redirect_uri"])?;
        for query in [
            "state=other&error=access_denied".to_string(),
            format!("state={}&code=correct&client_id=oaiapp_test", params["state"]),
        ] {
            let mut socket = TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).await?;
            socket.write_all(format!("GET /auth/callback?{query} HTTP/1.1\r\n\r\n").as_bytes()).await?;
        }
        Ok(())
    }

    async fn respond(chat: &Arc<ChatGpt>) -> Result<()> {
        let (sink, mut pieces) = tokio::sync::mpsc::unbounded_channel();
        let request = GenerateRequest {
            system: "instrucciones".into(),
            messages: vec![EngineMessage::user("hola"), EngineMessage::assistant("sí"), EngineMessage::user("sigue")],
            max_tokens: 5,
            format: Default::default(),
            meter: Default::default(),
        };
        let result = chat.generate(String::new(), request, sink).await;
        assert_eq!(pieces.try_recv().unwrap(), "hola");
        result
    }

    #[tokio::test]
    async fn cancelled_and_denied_attempts_do_not_exchange_codes() {
        let (chat, _) = server(ID, SCOPE, "").await;
        let result = chat
            .login(|url| async move {
                let url = Url::parse(&url)?;
                let params: HashMap<_, _> = url.query_pairs().into_owned().collect();
                let redirect = Url::parse(&params["redirect_uri"])?;
                let mut socket = TcpStream::connect(("127.0.0.1", redirect.port().unwrap())).await?;
                let query = format!("state={}&code=ignored&error=access_denied", params["state"]);
                socket.write_all(format!("GET /auth/callback?{query} HTTP/1.1\r\n\r\n").as_bytes()).await?;
                Ok(())
            })
            .await;
        assert_eq!(result.unwrap_err().to_string(), CANCEL);
        assert!(chat.secrets.get(CLIENT).unwrap().is_none());
        let result = chat
            .login(|_| async {
                chat.cancel();
                Ok(())
            })
            .await;
        assert_eq!(result.unwrap_err().to_string(), CANCEL);
        assert!(chat.session().unwrap().is_none());
    }

    #[tokio::test]
    async fn network_failure_keeps_refresh_but_logout_always_forgets_it() {
        let (mut chat, _) = server(ID, SCOPE, "").await;
        chat.authorize(browser, "test".into()).await.unwrap();
        let unavailable = TcpListener::bind("127.0.0.1:0").await.unwrap();
        Arc::get_mut(&mut chat).unwrap().auth = format!("http://{}", unavailable.local_addr().unwrap());
        drop(unavailable);
        assert!(chat.models().await.is_err());
        assert_eq!(chat.session().unwrap().unwrap().refresh_token, "first");
        assert!(chat.logout().await.unwrap_err().to_string().contains("Ajustes de ChatGPT"));
        assert!(chat.session().unwrap().is_none());
    }

    #[tokio::test]
    async fn registration_rotation_and_logout() {
        let (chat, calls) = server(ID, SCOPE, "data: {\"type\":\"response.completed\"}\n\n").await;
        chat.authorize(browser, "test".into()).await.unwrap();
        let host = chat.secrets.get(HOST).unwrap();
        let (a, b) = tokio::join!(chat.models(), chat.models());
        assert_eq!(a.unwrap()[0].slug, "b");
        assert_eq!(b.unwrap()[1].display_name, "A");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
        assert_eq!(chat.session().unwrap().unwrap().refresh_token, "second");
        respond(&chat).await.unwrap();
        chat.logout().await.unwrap();
        assert!(chat.session().unwrap().is_none());
        assert_eq!(chat.secrets.get(HOST).unwrap(), host);
        assert_eq!(chat.secrets.get(CLIENT).unwrap().unwrap(), "oaiapp_test");
    }

    #[tokio::test]
    async fn rejects_invalid_identity_and_keeps_sign_in_without_permission() {
        let (chat, _) = server(ID, SCOPE, "").await;
        assert!(chat.authorize(browser, "wrong".into()).await.is_err());
        assert!(chat.session().unwrap().is_none());
        let mut invalid = ID.to_owned();
        let pos = invalid.rfind('.').unwrap() + 1;
        invalid.replace_range(pos..pos + 1, if &ID[pos..pos + 1] == "A" { "B" } else { "A" });
        let (chat, _) = server(invalid.leak(), SCOPE, "").await;
        assert!(chat.authorize(browser, "test".into()).await.is_err());
        assert!(chat.session().unwrap().is_none());
        let (chat, _) = server(ID, "openid", "").await;
        assert_eq!(chat.authorize(browser, "test".into()).await.unwrap_err().to_string(), DENIED);
        assert!(chat.account().unwrap().email.is_some());
        assert!(!chat.account().unwrap().enabled);
        assert!(chat.models().await.is_err());
    }

    #[tokio::test]
    async fn interrupted_stream_and_revoked_refresh() {
        let (chat, _) = server(ID, SCOPE, "").await;
        chat.authorize(browser, "test".into()).await.unwrap();
        assert_eq!(respond(&chat).await.unwrap_err().to_string(), CONNECTION);
        let mut s = chat.session().unwrap().unwrap();
        s.expires = 0;
        chat.save(&s).unwrap();
        assert!(chat.models().await.is_err());
        assert!(chat.session().unwrap().is_none());
        let (chat,_)=server(ID,SCOPE,"data: {\"type\":\"response.failed\",\"response\":{\"error\":{\"code\":\"subscription_sharing_usage_limit_exceeded\"}}}\n\n").await;
        chat.authorize(browser, "test".into()).await.unwrap();
        assert_eq!(respond(&chat).await.unwrap_err().to_string(), USAGE);
        assert!(chat.account().unwrap().paused);
    }
}

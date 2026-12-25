use crate::{
    chatgpt::{Account, ChatGpt, API},
    cloud_engines,
    device_chat::{DeviceModel, DeviceRequest, DeviceStatus},
    device_local::{LocalModels, LocalState},
    engine::{CloudProvider, EngineMessage, GenerateRequest, TokenSink, CANCELLED},
    secrets::Secrets,
};
use anyhow::{anyhow, bail, ensure, Context, Result};
use futures_util::future::BoxFuture;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeMap,
    sync::{Arc, Mutex, RwLock},
    time::Duration,
};
use tokio::sync::mpsc;
use tokio_util::sync::CancellationToken;

pub const CONNECTION: &str = "Se ha cortado la conexión. Comprueba tu red y vuelve a intentarlo.";
pub const INVALID: &str =
    "La clave o la sesión ya no vale. Abre Ajustes → Modelos de la nube y añade otra clave o vuelve a entrar.";
pub const LIMIT: &str = "Has alcanzado el límite de uso o agotado el saldo. Revisa tu cuenta.";

#[derive(Default, Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Engine {
    #[default]
    Apple,
    Chatgpt,
    Claude,
    Openai,
    Gemini,
    /// Un GGUF del usuario, dentro del dispositivo.
    Local,
}

impl Engine {
    pub fn id(self) -> &'static str {
        match self {
            Self::Apple => "apple",
            Self::Chatgpt => "chatgpt",
            Self::Claude => "claude",
            Self::Openai => "openai",
            Self::Gemini => "gemini",
            Self::Local => "local",
        }
    }
    /// Lo que se escribe sale del dispositivo.
    pub fn is_cloud(self) -> bool {
        !matches!(self, Self::Apple | Self::Local)
    }
    fn provider(self) -> Result<CloudProvider> {
        Ok(match self {
            Self::Claude => CloudProvider::Claude,
            Self::Openai => CloudProvider::Openai,
            Self::Gemini => CloudProvider::Gemini,
            _ => bail!("Este modelo no usa clave."),
        })
    }
    fn key(self) -> Result<String> {
        self.provider()?;
        Ok(format!("device_{}_api_key", self.id()))
    }
}

const PROVIDERS: [Engine; 3] = [Engine::Claude, Engine::Openai, Engine::Gemini];

#[derive(Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct Selection {
    pub engine: Engine,
    pub models: BTreeMap<Engine, String>,
}
impl Default for Selection {
    fn default() -> Self {
        Self {
            engine: Engine::Apple,
            models: BTreeMap::from([
                (Engine::Claude, "claude-opus-5-6".into()),
                (Engine::Openai, "gpt-6.3-astra".into()),
                (Engine::Gemini, "gemini-3.8-flash".into()),
                (Engine::Chatgpt, String::new()),
                // La carpeta y el nombre del archivo; vacío hasta que elija uno.
                (Engine::Local, String::new()),
            ]),
        }
    }
}

#[derive(Serialize)]
pub struct CloudState {
    #[serde(flatten)]
    pub selection: Selection,
    pub configured: Vec<Engine>,
    pub account: Account,
    pub apple: DeviceStatus,
    /// Los modelos guardados aquí. En el ordenador no hay.
    pub local: Option<LocalState>,
}

impl CloudState {
    pub fn status(&self) -> DeviceStatus {
        let engine = self.selection.engine;
        if engine == Engine::Apple {
            return self.apple.clone();
        }
        if engine == Engine::Local {
            let device = self.apple.device.clone();
            return match &self.local {
                Some(local) => local.status(&self.selection.models[&engine], device),
                None => DeviceStatus { device, ..DeviceStatus::default() },
            };
        }
        let available = self.configured.contains(&engine);
        let mut model = self.selection.models[&engine].clone();
        if engine == Engine::Chatgpt {
            model = self
                .account
                .models
                .iter()
                .find(|m| m.slug == model)
                .map_or_else(|| "ChatGPT".to_string(), |m| m.display_name.clone());
        }
        DeviceStatus {
            device: self.apple.device.clone(),
            model,
            available,
            context_size: 40_000,
            detail: (!available).then(|| {
                if engine == Engine::Chatgpt {
                    "Entra en ChatGPT y activa tu plan en Ajustes → Modelos de la nube."
                } else {
                    "Añade la clave en Ajustes → Modelos de la nube."
                }
                .into()
            }),
        }
    }
}

pub struct DeviceModels {
    apple: Arc<dyn DeviceModel>,
    local: Option<Arc<LocalModels>>,
    secrets: Arc<Secrets>,
    pub chatgpt: Arc<ChatGpt>,
    selection: RwLock<Selection>,
    runs: Mutex<BTreeMap<String, CancellationToken>>,
    base: String,
}

impl DeviceModels {
    pub fn new(apple: Arc<dyn DeviceModel>, secrets: Arc<Secrets>) -> Result<Self> {
        Ok(Self {
            apple,
            local: None,
            chatgpt: Arc::new(ChatGpt::production(secrets.clone())?),
            secrets,
            selection: Default::default(),
            runs: Default::default(),
            base: API.into(),
        })
    }

    pub fn with_local(mut self, local: Arc<LocalModels>) -> Self {
        self.local = Some(local);
        self
    }

    pub fn local(&self) -> Result<&Arc<LocalModels>> {
        self.local.as_ref().context("Los modelos de este equipo se eligen en Ajustes → Modelo.")
    }

    #[cfg(all(test, not(target_os = "ios")))]
    pub(crate) fn set_test_base(&mut self, base: String) {
        self.base = base;
    }

    pub(crate) fn configure(&self, selection: Selection) {
        if let Some(local) = self.local.as_ref().filter(|_| selection.engine != Engine::Local) {
            local.release();
        }
        *self.selection.write().unwrap() = selection;
    }

    pub async fn state(&self) -> Result<CloudState> {
        let apple = self.apple.status().await?;
        let mut selection = self.selection.read().unwrap().clone();
        let account = self.chatgpt.account()?;
        let mut configured = Vec::new();
        for provider in PROVIDERS {
            if self.secrets.get(&provider.key()?)?.is_some() {
                configured.push(provider);
            }
        }
        if account.enabled {
            configured.push(Engine::Chatgpt);
            if let Some(first) = account.models.first() {
                if !account.models.iter().any(|m| m.slug == selection.models[&Engine::Chatgpt]) {
                    selection.models.insert(Engine::Chatgpt, first.slug.clone());
                }
            }
        }
        let local = match &self.local {
            Some(local) => Some(local.list().await?),
            None => None,
        };
        Ok(CloudState { apple, selection, configured, account, local })
    }

    pub async fn set_key(&self, provider: Engine, key: &str) -> Result<()> {
        let name = provider.key()?;
        let key = key.trim();
        if key.is_empty() {
            return self.secrets.delete(&name);
        }
        ensure!(key.bytes().all(|b| b.is_ascii_graphic()), "Revisa la clave que has pegado.");
        let http = reqwest::Client::builder()
            .redirect(reqwest::redirect::Policy::none())
            .timeout(Duration::from_secs(20))
            .build()?;
        let call = match provider.provider()? {
            CloudProvider::Claude => http
                .get("https://api.anthropic.com/v1/models")
                .header("anthropic-version", "2023-06-01")
                .header("x-api-key", key),
            CloudProvider::Openai => http.get(format!("{}/models", self.base)).bearer_auth(key),
            CloudProvider::Gemini => {
                http.get("https://generativelanguage.googleapis.com/v1beta/models").header("x-goog-api-key", key)
            }
        };
        let response = call.send().await.map_err(|_| anyhow!(CONNECTION))?;
        match response.status().as_u16() {
            200 => {
                let body: serde_json::Value = response.json().await.map_err(|_| anyhow!(CONNECTION))?;
                ensure!(
                    body[if provider == Engine::Gemini { "models" } else { "data" }].is_array(),
                    "No se pudo comprobar la clave."
                );
                self.secrets.set(&name, key)
            }
            429 => bail!(LIMIT),
            400..=499 => bail!("El proveedor ha rechazado la clave. Revísala en Ajustes."),
            _ => bail!(CONNECTION),
        }
    }

    async fn stream(
        &self,
        selection: Selection,
        request: DeviceRequest,
        sink: TokenSink,
        cancel: CancellationToken,
    ) -> Result<()> {
        let engine = selection.engine;
        let model = selection.models[&engine].clone();
        let mut messages: Vec<_> =
            request.history.into_iter().map(|(role, text)| EngineMessage::new(role, text)).collect();
        messages.push(EngineMessage::user(request.prompt));
        let input = GenerateRequest {
            system: request.instructions,
            messages,
            max_tokens: 8192,
            format: Default::default(),
            meter: request.meter,
        };
        if engine == Engine::Chatgpt {
            return self.chatgpt.generate(model, input, sink).await;
        }
        let key = self.secrets.get(&engine.key()?)?.context(INVALID)?;
        let backend = cloud_engines::build(engine.provider()?, model, &self.base, key)
            .map_err(|_| anyhow!("No se pudo preparar el modelo."))?;
        if let Err(error) = backend.generate(input, Some(sink), cancel).await {
            if let Some(http) = error.downcast_ref::<cloud_engines::HttpFailure>() {
                match http.0.as_u16() {
                    401 | 403 => bail!(INVALID),
                    429 => bail!(LIMIT),
                    400 | 404 => bail!("El proveedor ha rechazado la petición. Revisa el modelo en Ajustes."),
                    _ => bail!(CONNECTION),
                }
            }
            if engine == Engine::Claude {
                let reason = format!("{error:#}");
                if reason.contains("401") || reason.contains("authentication_error") {
                    bail!(INVALID);
                }
                if reason.contains("429") || reason.contains("rate_limit_error") {
                    bail!(LIMIT);
                }
            }
            bail!(CONNECTION);
        }
        Ok(())
    }
}

impl DeviceModel for DeviceModels {
    fn status(&self) -> BoxFuture<'_, Result<DeviceStatus>> {
        Box::pin(async { Ok(self.state().await?.status()) })
    }

    fn generate(&self, request: DeviceRequest, texts: mpsc::UnboundedSender<String>) -> BoxFuture<'_, Result<()>> {
        let selection = self.selection.read().unwrap().clone();
        if selection.engine == Engine::Apple {
            return self.apple.generate(request, texts);
        }
        if selection.engine == Engine::Local {
            return Box::pin(
                async move { self.local()?.generate(&selection.models[&Engine::Local], request, texts).await },
            );
        }
        let id = request.id.clone();
        let token = CancellationToken::new();
        self.runs.lock().unwrap().insert(id.clone(), token.clone());
        Box::pin(async move {
            let (sink, mut pieces) = mpsc::unbounded_channel::<String>();
            let collect = async {
                let mut full = String::new();
                while let Some(piece) = pieces.recv().await {
                    full.push_str(&piece);
                    let _ = texts.send(full.clone());
                }
            };
            let generate = async {
                tokio::select! {
                    biased;
                    _=token.cancelled()=>Err(anyhow!(CANCELLED)),
                    result=self.stream(selection,request,sink,token.clone())=>result,
                }
            };
            let (result, ()) = tokio::join!(generate, collect);
            self.runs.lock().unwrap().remove(&id);
            result
        })
    }

    fn cancel(&self, id: &str) {
        if let Some(token) = self.runs.lock().unwrap().get(id) {
            token.cancel();
        } else if !self.local.as_ref().is_some_and(|local| local.cancel(id)) {
            self.apple.cancel(id);
        }
    }
}

#[cfg(all(test, not(target_os = "ios")))]
mod tests {
    use super::*;
    use crate::device_chat::NoModel;
    use axum::{
        http::{HeaderMap, StatusCode},
        routing::{get, post},
        Json, Router,
    };
    use serde_json::json;

    async fn server(status: StatusCode) -> DeviceModels {
        let routes=Router::new()
            .route("/models",get(|headers:HeaderMap|async move{
                let ok=headers["authorization"]=="Bearer accepted";
                (if ok {StatusCode::OK} else {StatusCode::UNAUTHORIZED},Json(json!({"data":[]})))
            }))
            .route("/chat/completions",post(move ||async move{
                if status==StatusCode::NO_CONTENT {std::future::pending::<()>().await;}
                if status!=StatusCode::OK {return (status,r#"{"error":{"message":"accepted"}}"#);}
                (status,"data: {\"choices\":[{\"delta\":{\"content\":\"ho\"}}]}\n\ndata: {\"choices\":[{\"delta\":{\"content\":\"la\"},\"finish_reason\":\"stop\"}]}\n\ndata: [DONE]\n\n")
            }));
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let mut models = DeviceModels::new(Arc::new(NoModel), Arc::new(Secrets::in_memory())).unwrap();
        models.base = format!("http://{}", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, routes).await.unwrap() });
        models.configure(Selection { engine: Engine::Openai, ..Default::default() });
        assert!(!models.status().await.unwrap().available);
        assert!(models.set_key(Engine::Openai, "rejected").await.is_err());
        assert!(!models.status().await.unwrap().available);
        models.set_key(Engine::Openai, "accepted").await.unwrap();
        let status = models.status().await.unwrap();
        assert!(status.available);
        assert_eq!(status.context_size, 40_000);
        assert!(!serde_json::to_string(&models.state().await.unwrap()).unwrap().contains("accepted"));
        models
    }

    fn request() -> DeviceRequest {
        DeviceRequest {
            id: "run".into(),
            instructions: "prueba".into(),
            prompt: "hola".into(),
            history: vec![],
            meter: Default::default(),
        }
    }

    #[tokio::test]
    async fn accumulated_text_and_key_removal() {
        let models = server(StatusCode::OK).await;
        let (texts, mut rx) = mpsc::unbounded_channel();
        models.generate(request(), texts).await.unwrap();
        assert_eq!(rx.recv().await.unwrap(), "ho");
        assert_eq!(rx.recv().await.unwrap(), "hola");
        models.set_key(Engine::Openai, "").await.unwrap();
        assert!(!models.status().await.unwrap().available);
    }

    #[tokio::test]
    async fn cancel_only_the_selected_run() {
        let models = server(StatusCode::NO_CONTENT).await;
        let (texts, _) = mpsc::unbounded_channel();
        let mut work = models.generate(request(), texts);
        models.cancel("other");
        assert!(tokio::time::timeout(Duration::from_millis(50), &mut work).await.is_err());
        models.cancel("run");
        assert_eq!(work.await.unwrap_err().to_string(), CANCELLED);
        assert!(models.runs.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn hides_provider_errors() {
        for (status, message) in [(StatusCode::UNAUTHORIZED, INVALID), (StatusCode::TOO_MANY_REQUESTS, LIMIT)] {
            let models = server(status).await;
            let (texts, _) = mpsc::unbounded_channel();
            assert_eq!(models.generate(request(), texts).await.unwrap_err().to_string(), message);
        }
    }
}

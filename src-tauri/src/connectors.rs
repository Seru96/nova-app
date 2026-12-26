//! Conectores: servicios de fuera que Nova puede usar en nombre del usuario.
//!
//! GitHub va hecho a medida, porque subir una app entera archivo a archivo con un
//! modelo no funciona. Los demás son servidores MCP de internet. Cada acción lee,
//! cambia o hace algo que no se puede deshacer, y el usuario decide si se permite,
//! se pregunta o se bloquea. Lo decide este código, no el modelo.

pub mod folders;
pub mod github;
mod remote;
mod signin;

use crate::secrets::Secrets;
use crate::tools::clip;
use anyhow::{bail, Context, Result};
use chrono::{DateTime, Utc};
use folders::Link;
use github::GitHub;
use remote::{NeedsLogin, Remote};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use signin::{Client, Grant};
use std::collections::{BTreeMap, HashMap};
use std::future::Future;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio_util::sync::CancellationToken;
use url::Url;

pub const GITHUB: &str = "github";
pub const FIND: &str = "find_tools";
/// Pasado este tiempo se vuelve a preguntar al servicio qué sabe hacer.
const FRESH_HOURS: i64 = 24;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Solo mira.
    Read,
    /// Crea o cambia algo.
    Write,
    /// No se puede deshacer.
    Danger,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Permission {
    Allow,
    Ask,
    Block,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ToolInfo {
    pub name: String,
    pub title: String,
    pub description: String,
    pub schema: Value,
    pub kind: Kind,
}

/// Un servicio que se puede conectar con un botón.
struct Known {
    id: &'static str,
    name: &'static str,
    about: &'static str,
    url: &'static str,
    scopes: &'static str,
    /// Para los que no aceptan aplicaciones desconocidas: dónde se registra una.
    register: Option<&'static str>,
    /// La de Nova, registrada una vez para todos. Es pública: identifica a la app,
    /// no a una cuenta, y va sin secreto.
    client_id: Option<&'static str>,
    extra: &'static [(&'static str, &'static str)],
    redirect_host: &'static str,
    port: u16,
}

const PLAIN: Known = Known {
    id: "",
    name: "",
    about: "",
    url: "",
    scopes: "",
    register: None,
    client_id: None,
    extra: &[],
    redirect_host: "127.0.0.1",
    port: 0,
};

const GOOGLE: Known = Known {
    register: Some("https://console.cloud.google.com/auth/clients"),
    extra: &[("access_type", "offline"), ("prompt", "consent")],
    ..PLAIN
};

const KNOWN: &[Known] = &[
    Known { id: GITHUB, name: "GitHub", about: "Repositorios, PR, incidencias y comprobaciones. Sube las apps que hace Nova.", ..PLAIN },
    Known { id: "notion", name: "Notion", about: "Busca, lee y escribe páginas y bases de datos.", url: "https://mcp.notion.com/mcp", ..PLAIN },
    Known { id: "linear", name: "Linear", about: "Tareas, proyectos y comentarios.", url: "https://mcp.linear.app/mcp", ..PLAIN },
    Known { id: "atlassian", name: "Jira y Confluence", about: "Incidencias de Jira y páginas de Confluence.", url: "https://mcp.atlassian.com/v1/mcp/authv2", ..PLAIN },
    Known { id: "sentry", name: "Sentry", about: "Errores de tus aplicaciones.", url: "https://mcp.sentry.dev/mcp", ..PLAIN },
    Known {
        id: "google_drive",
        name: "Google Drive",
        about: "Busca y lee tus archivos, y crea otros nuevos.",
        url: "https://drivemcp.googleapis.com/mcp/v1",
        scopes: "https://www.googleapis.com/auth/drive.readonly https://www.googleapis.com/auth/drive.file",
        ..GOOGLE
    },
    Known {
        id: "google_calendar",
        name: "Google Calendar",
        about: "Mira tu agenda y crea citas.",
        url: "https://calendarmcp.googleapis.com/mcp/v1",
        scopes: "https://www.googleapis.com/auth/calendar.calendarlist.readonly https://www.googleapis.com/auth/calendar.events",
        ..GOOGLE
    },
    Known {
        id: "slack",
        name: "Slack",
        about: "Busca mensajes, lee canales y escribe en ellos.",
        url: "https://mcp.slack.com/mcp",
        register: Some("https://api.slack.com/apps"),
        redirect_host: "localhost",
        port: 47_821,
        ..PLAIN
    },
];

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct Saved {
    id: String,
    name: String,
    url: String,
    /// Lo ha añadido el usuario con su dirección.
    custom: bool,
    connected: bool,
    account: String,
    /// La aplicación registrada por el usuario.
    client_id: String,
    permissions: BTreeMap<String, Permission>,
    tools: Vec<ToolInfo>,
    checked_at: Option<DateTime<Utc>>,
    grant: Option<Grant>,
    problem: String,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
struct State {
    connectors: Vec<Saved>,
    /// Carpetas de este equipo que están en un repositorio.
    folders: BTreeMap<String, Link>,
}

/// Va al llavero.
#[derive(Default, Serialize, Deserialize)]
struct Keys {
    access: String,
    #[serde(default)]
    refresh: Option<String>,
    #[serde(default)]
    expires: Option<i64>,
    #[serde(default)]
    client_secret: Option<String>,
}

/// Un inicio de sesión en marcha, para que la pantalla diga qué hacer.
#[derive(Debug, Clone, Serialize)]
pub struct Waiting {
    /// Lo que hay que escribir en la página, si hace falta.
    code: Option<String>,
    url: String,
    #[serde(skip)]
    cancel: CancellationToken,
}

#[derive(Debug, Serialize)]
pub struct Shown {
    id: String,
    name: String,
    about: String,
    url: String,
    custom: bool,
    connected: bool,
    account: String,
    problem: String,
    waiting: Option<Waiting>,
    /// Basta con iniciar sesión, sin claves ni registros.
    ready: bool,
    /// Dónde registrar una aplicación, si el servicio la pide.
    register: Option<&'static str>,
    client_id: String,
    redirect: Option<String>,
    tools: Vec<ShownTool>,
}

#[derive(Debug, Serialize)]
struct ShownTool {
    name: String,
    title: String,
    description: String,
    kind: Kind,
    permission: Permission,
}

/// Con qué conectar. Todo es opcional.
#[derive(Debug, Default, Deserialize)]
#[serde(default)]
pub struct Credentials {
    pub key: String,
    pub client_id: String,
    pub client_secret: String,
}

/// Una acción de un conector, lista para que la use el agente.
#[derive(Debug, Clone, PartialEq)]
pub struct ConnectorTool {
    /// `notion__search`: el nombre que ve el modelo.
    pub visible: String,
    pub connector: String,
    pub label: String,
    pub info: ToolInfo,
    pub permission: Permission,
}

impl ConnectorTool {
    fn line(&self) -> String {
        if self.connector == GITHUB {
            return format!("- {} {}", self.visible, self.info.description);
        }
        let about: String = self.info.description.split_whitespace().collect::<Vec<_>>().join(" ");
        let arguments = crate::mcp::describe_schema(&self.info.schema);
        format!("- {} {{{arguments}}}: [{}] {}", self.visible, self.label, clip(&about, 300))
    }
}

pub struct Connectors {
    path: PathBuf,
    state: Mutex<State>,
    secrets: Arc<Secrets>,
    /// No sigue redirecciones: un permiso solo va a quien lo pidió.
    http: reqwest::Client,
    github: github::Places,
    live: Mutex<HashMap<String, Arc<Remote>>>,
    waiting: Mutex<HashMap<String, Waiting>>,
    /// Renovar dos veces a la vez el mismo permiso puede anularlo.
    renewing: tokio::sync::Mutex<()>,
}

fn secret_name(id: &str) -> String {
    format!("connector_{id}")
}

fn known(id: &str) -> Option<&'static Known> {
    KNOWN.iter().find(|known| known.id == id)
}

fn default_permission(custom: bool, kind: Kind) -> Permission {
    // Un servidor cualquiera puede decir que solo lee y no ser verdad.
    if kind == Kind::Read && !custom {
        Permission::Allow
    } else {
        Permission::Ask
    }
}

impl Saved {
    fn permission(&self, tool: &ToolInfo) -> Permission {
        let chosen = self.permissions.get(&tool.name).copied();
        match chosen.unwrap_or(default_permission(self.custom, tool.kind)) {
            // Lo que no tiene vuelta atrás se pregunta siempre.
            Permission::Allow if tool.kind == Kind::Danger => Permission::Ask,
            permission => permission,
        }
    }
}

/// «mi_servidor», a partir de lo que ha escrito el usuario.
fn identifier(name: &str) -> String {
    let id: String = name.to_lowercase().chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
    let id = id.split('_').filter(|part| !part.is_empty()).collect::<Vec<_>>().join("_");
    if id.is_empty() { "servidor".into() } else { id.chars().take(30).collect() }
}

impl Connectors {
    pub fn open(data_dir: &Path, secrets: Arc<Secrets>) -> Result<Self> {
        Self::with(data_dir, secrets, github::Places::default())
    }

    pub(crate) fn with(data_dir: &Path, secrets: Arc<Secrets>, github: github::Places) -> Result<Self> {
        let path = data_dir.join("connectors.json");
        let state = match std::fs::read(&path) {
            Ok(bytes) => serde_json::from_slice(&bytes).with_context(|| format!("{} está dañado", path.display()))?,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => State::default(),
            Err(error) => return Err(error).with_context(|| format!("no se pudo leer {}", path.display())),
        };
        let http = reqwest::Client::builder()
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(60))
            .redirect(reqwest::redirect::Policy::none())
            .user_agent(concat!("Nova/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            path,
            state: Mutex::new(state),
            secrets,
            http,
            github,
            live: Mutex::default(),
            waiting: Mutex::default(),
            renewing: Default::default(),
        })
    }

    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
    }

    fn change<T>(&self, edit: impl FnOnce(&mut State) -> T) -> Result<T> {
        let mut state = self.state();
        let mut next = state.clone();
        let result = edit(&mut next);
        let temporary = self.path.with_extension("tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(&next)?)?;
        std::fs::rename(&temporary, &self.path).context("no se pudieron guardar los conectores")?;
        *state = next;
        Ok(result)
    }

    /// Cambia uno, que se crea si todavía no estaba guardado.
    fn edit(&self, id: &str, edit: impl FnOnce(&mut Saved)) -> Result<()> {
        self.change(|state| {
            if !state.connectors.iter().any(|saved| saved.id == id) {
                state.connectors.push(Saved { id: id.into(), ..Default::default() });
            }
            if let Some(saved) = state.connectors.iter_mut().find(|saved| saved.id == id) {
                edit(saved);
            }
        })
    }

    /// Lo guardado, con el nombre y la dirección de la lista si es de los conocidos.
    fn find(&self, id: &str) -> Result<Saved> {
        let saved = self.state().connectors.iter().find(|saved| saved.id == id).cloned();
        match (saved, known(id)) {
            (Some(saved), None) => Ok(saved),
            (saved, Some(known)) => {
                Ok(Saved { id: id.into(), name: known.name.into(), url: known.url.into(), custom: false, ..saved.unwrap_or_default() })
            }
            (None, None) => bail!("Ese conector ya no existe."),
        }
    }

    fn all(&self) -> Vec<Saved> {
        let custom: Vec<String> = self.state().connectors.iter().filter(|saved| saved.custom).map(|saved| saved.id.clone()).collect();
        KNOWN.iter().map(|known| known.id.to_string()).chain(custom).filter_map(|id| self.find(&id).ok()).collect()
    }

    pub fn list(&self) -> Vec<Shown> {
        let waiting = self.waiting.lock().unwrap().clone();
        let show = |saved: Saved| {
            let known = known(&saved.id);
            let mut tools: Vec<ShownTool> = Vec::new();
            for tool in self.known_tools(&saved) {
                let permission = saved.permission(&tool);
                let description = if saved.id == GITHUB { String::new() } else { clip(&tool.description, 200) };
                tools.push(ShownTool { name: tool.name, title: tool.title, description, kind: tool.kind, permission });
            }
            Shown {
                about: known.map(|known| known.about.to_string()).unwrap_or_default(),
                waiting: waiting.get(&saved.id).cloned(),
                ready: match known {
                    Some(known) if known.id == GITHUB => self.github.client_id.is_some(),
                    Some(known) => known.register.is_none() || known.client_id.is_some(),
                    None => true,
                },
                register: known.and_then(|known| known.register),
                redirect: known.filter(|known| known.port > 0).map(|known| format!("http://{}:{}/callback", known.redirect_host, known.port)),
                tools,
                id: saved.id,
                name: saved.name,
                url: saved.url,
                custom: saved.custom,
                connected: saved.connected,
                account: saved.account,
                problem: saved.problem,
                client_id: saved.client_id,
            }
        };
        self.all().into_iter().map(show).collect()
    }

    fn known_tools(&self, saved: &Saved) -> Vec<ToolInfo> {
        match (saved.connected, saved.id == GITHUB) {
            (false, _) => Vec::new(),
            (true, true) => github::tools(),
            (true, false) => saved.tools.clone(),
        }
    }

    // ------------------------------------------------------------ Conectar ---

    /// Añade un servidor por su dirección. Devuelve su identificador.
    pub fn add(&self, name: &str, url: &str) -> Result<String> {
        let (name, url) = (name.trim(), signin::check_url(url)?);
        if name.is_empty() || name.chars().count() > 40 {
            bail!("Escribe un nombre de hasta 40 letras.");
        }
        self.change(|state| {
            let base = identifier(name);
            let taken = |id: &String| known(id).is_some() || state.connectors.iter().any(|saved| saved.id == *id);
            let id = std::iter::once(base.clone()).chain((2..).map(|n| format!("{base}_{n}"))).find(|id| !taken(id)).unwrap_or(base);
            state.connectors.push(Saved { id: id.clone(), name: name.into(), url: url.into(), custom: true, ..Default::default() });
            id
        })
    }

    /// Empieza a conectar. Devuelve la página que hay que abrir en este equipo, si hace falta.
    pub async fn connect(self: &Arc<Self>, id: &str, given: Credentials) -> Result<Option<Url>> {
        let saved = self.find(id)?;
        self.stop_waiting(id);
        let key = given.key.trim();
        if id == GITHUB {
            if key.is_empty() {
                self.github_code().await?;
            } else {
                self.finish_github(github::Granted { access_token: key.into(), ..Default::default() }).await?;
            }
            return Ok(None);
        }
        if !given.client_id.trim().is_empty() {
            let secret = given.client_secret.trim();
            self.secrets.set(&format!("{}_client", secret_name(id)), secret)?;
            self.edit(id, |saved| saved.client_id = given.client_id.trim().into())?;
        }
        let saved = Saved { client_id: self.find(id)?.client_id, ..saved };
        let url = signin::check_url(&saved.url)?;
        self.live.lock().unwrap().remove(id);
        let remote = self.remote(&saved)?;
        if !key.is_empty() {
            let tools = remote.tools(Some(key)).await.context("El servicio no acepta esa clave")?;
            self.finish(id, Some(Keys { access: key.into(), ..Default::default() }), None, tools)?;
            return Ok(None);
        }
        let challenge = match remote.tools(None).await {
            Ok(tools) => {
                self.finish(id, None, None, tools)?;
                return Ok(None);
            }
            Err(error) => match error.downcast::<NeedsLogin>() {
                Ok(NeedsLogin(challenge)) => challenge,
                Err(error) => return Err(error),
            },
        };
        let known = known(id).unwrap_or(&PLAIN);
        let client = (!saved.client_id.is_empty()).then(|| {
            let secret = self.secrets.get(&format!("{}_client", secret_name(id))).ok().flatten();
            Client { id: saved.client_id.clone(), secret: secret.filter(|secret| !secret.is_empty()) }
        });
        let client = client.or(known.client_id.map(|id| Client { id: id.into(), secret: None }));
        if client.is_none() && known.register.is_some() {
            bail!("{} pide que registres antes una aplicación. Pega aquí su ID de cliente.", saved.name);
        }
        let asked = signin::Asked {
            url: &url,
            challenge: &challenge,
            client,
            scopes: known.scopes,
            extra: known.extra,
            redirect_host: known.redirect_host,
            port: known.port,
        };
        let signin::Prepared { login, grant, secret } = signin::prepare(&self.http, asked).await?;
        let page = login.url.clone();
        let (this, id) = (Arc::clone(self), id.to_string());
        self.wait(&id.clone(), None, page.as_str(), async move {
            let extra = [("resource", grant.resource.as_str())];
            let tokens = login.redeem(&this.http, &extra).await?;
            let expires = tokens.refresh_token.is_some().then(|| Utc::now().timestamp() + tokens.expires_in as i64);
            let keys = Keys { access: tokens.access_token, refresh: tokens.refresh_token, expires, client_secret: secret };
            let tools = this.remote(&this.find(&id)?)?.tools(Some(&keys.access)).await?;
            this.finish(&id, Some(keys), Some(grant), tools)
        });
        Ok(Some(page))
    }

    /// Deja un inicio de sesión en marcha y apunta cómo acaba.
    fn wait(self: &Arc<Self>, id: &str, code: Option<String>, url: &str, work: impl Future<Output = Result<()>> + Send + 'static) {
        let cancel = CancellationToken::new();
        self.waiting.lock().unwrap().insert(id.into(), Waiting { code, url: url.into(), cancel: cancel.clone() });
        let (this, id) = (Arc::clone(self), id.to_string());
        tokio::spawn(async move {
            let outcome = tokio::select! {
                outcome = work => outcome,
                () = cancel.cancelled() => return,
            };
            if let Err(error) = outcome {
                tracing::warn!(%error, connector = id, "no se ha conectado");
                let problem = format!("{error:#}");
                if let Err(error) = this.edit(&id, |saved| saved.problem = problem) {
                    tracing::error!(%error, "no se pudo guardar el fallo del conector");
                }
            }
            // Si mientras tanto ha empezado otro, ese sigue.
            let mut waiting = this.waiting.lock().unwrap();
            if !cancel.is_cancelled() {
                waiting.remove(&id);
            }
        });
    }

    pub fn stop_waiting(&self, id: &str) {
        if let Some(waiting) = self.waiting.lock().unwrap().remove(id) {
            waiting.cancel.cancel();
        }
    }

    fn finish(&self, id: &str, keys: Option<Keys>, grant: Option<Grant>, tools: Vec<ToolInfo>) -> Result<()> {
        match keys {
            Some(keys) => self.secrets.set(&secret_name(id), &serde_json::to_string(&keys)?)?,
            None => self.secrets.delete(&secret_name(id))?,
        }
        self.edit(id, |saved| {
            saved.connected = true;
            saved.problem.clear();
            saved.grant = grant;
            saved.tools = tools;
            saved.checked_at = Some(Utc::now());
        })
    }

    async fn github_code(self: &Arc<Self>) -> Result<()> {
        let started = github::start_login(&self.http, &self.github).await?;
        let (code, url) = (started.user_code.clone(), started.verification_uri.clone());
        let this = Arc::clone(self);
        self.wait(GITHUB, Some(code), &url, async move {
            let granted = github::finish_login(&this.http, &this.github, started).await?;
            this.finish_github(granted).await
        });
        Ok(())
    }

    async fn finish_github(&self, granted: github::Granted) -> Result<()> {
        let github = GitHub::new(self.github.api.clone(), &granted.access_token)?;
        let account = github.login().await?;
        let expires = granted.expires_in.map(|seconds| Utc::now().timestamp() + seconds);
        let keys = Keys { access: granted.access_token, refresh: granted.refresh_token, expires, client_secret: None };
        self.finish(GITHUB, Some(keys), None, Vec::new())?;
        self.edit(GITHUB, |saved| saved.account = account)
    }

    /// Olvida el permiso. Los que ha añadido el usuario desaparecen.
    pub fn remove(&self, id: &str) -> Result<()> {
        self.stop_waiting(id);
        let custom = self.find(id)?.custom;
        self.secrets.delete(&secret_name(id))?;
        self.live.lock().unwrap().remove(id);
        if custom {
            self.secrets.delete(&format!("{}_client", secret_name(id)))?;
        }
        self.change(|state| {
            state.connectors.retain(|saved| !(custom && saved.id == id));
            if let Some(saved) = state.connectors.iter_mut().find(|saved| saved.id == id) {
                *saved = Saved { id: id.into(), client_id: std::mem::take(&mut saved.client_id), ..Default::default() };
            }
        })
    }

    pub fn allow(&self, id: &str, tools: &[String], permission: Permission) -> Result<()> {
        let saved = self.find(id)?;
        let known = self.known_tools(&saved);
        if tools.iter().any(|name| !known.iter().any(|tool| tool.name == *name)) {
            bail!("Esa acción ya no existe.");
        }
        self.edit(id, |saved| {
            for tool in tools {
                saved.permissions.insert(tool.clone(), permission);
            }
        })
    }

    // ---------------------------------------------------------------- Usar ---

    fn remote(&self, saved: &Saved) -> Result<Arc<Remote>> {
        let mut live = self.live.lock().unwrap();
        if let Some(remote) = live.get(&saved.id) {
            return Ok(Arc::clone(remote));
        }
        let remote = Arc::new(Remote::new(self.http.clone(), signin::check_url(&saved.url)?));
        live.insert(saved.id.clone(), Arc::clone(&remote));
        Ok(remote)
    }

    fn keys(&self, id: &str) -> Result<Option<Keys>> {
        let Some(text) = self.secrets.get(&secret_name(id))? else { return Ok(None) };
        Ok(Some(serde_json::from_str(&text).context("El permiso guardado está dañado. Vuelve a conectarlo.")?))
    }

    /// El permiso vigente. `rejected` es el que acaba de rechazar el servicio.
    async fn token(&self, saved: &Saved, rejected: Option<&str>) -> Result<Option<String>> {
        let _turn = self.renewing.lock().await;
        let Some(mut keys) = self.keys(&saved.id)? else {
            return if rejected.is_some() || saved.grant.is_some() { Err(NeedsLogin(String::new()).into()) } else { Ok(None) };
        };
        let old = keys.expires.is_some_and(|at| at - 60 < Utc::now().timestamp());
        if !old && rejected != Some(keys.access.as_str()) {
            return Ok(Some(keys.access));
        }
        let (Some(grant), Some(refresh)) = (&saved.grant, &keys.refresh) else {
            return Err(NeedsLogin(String::new()).into());
        };
        let tokens = match signin::refresh(&self.http, grant, self.client_secret(saved, &keys)?, refresh).await {
            Err(error) if error.is::<crate::oauth::Expired>() => return Err(NeedsLogin(String::new()).into()),
            tokens => tokens?,
        };
        keys.access = tokens.access_token;
        keys.expires = Some(Utc::now().timestamp() + tokens.expires_in as i64);
        if tokens.refresh_token.is_some() {
            keys.refresh = tokens.refresh_token;
        }
        self.secrets.set(&secret_name(&saved.id), &serde_json::to_string(&keys)?)?;
        Ok(Some(keys.access))
    }

    fn client_secret(&self, saved: &Saved, keys: &Keys) -> Result<Option<String>> {
        if saved.client_id.is_empty() {
            return Ok(keys.client_secret.clone());
        }
        Ok(self.secrets.get(&format!("{}_client", secret_name(&saved.id)))?.filter(|secret| !secret.is_empty()))
    }

    pub async fn call(&self, tool: &ConnectorTool, arguments: &Value) -> Result<String> {
        let saved = self.find(&tool.connector)?;
        let remote = self.remote(&saved)?;
        let outcome = async {
            let token = self.token(&saved, None).await?;
            match remote.call(token.as_deref(), &tool.info, arguments).await {
                // Un 401 llega antes de hacer nada: se puede repetir.
                Err(error) if error.is::<NeedsLogin>() && token.is_some() => {
                    let token = self.token(&saved, token.as_deref()).await?;
                    remote.call(token.as_deref(), &tool.info, arguments).await
                }
                outcome => outcome,
            }
        }
        .await;
        self.note_problem(&tool.connector, &outcome);
        outcome
    }

    /// Si hay que volver a entrar, se dice también en Ajustes.
    pub fn note_problem<T>(&self, id: &str, outcome: &Result<T>) {
        let problem = match outcome {
            Ok(_) => String::new(),
            Err(error) if error.is::<NeedsLogin>() => "El permiso ha caducado. Vuelve a conectarlo.".into(),
            Err(_) => return,
        };
        if self.find(id).is_ok_and(|saved| saved.problem != problem) {
            if let Err(error) = self.edit(id, |saved| saved.problem = problem) {
                tracing::error!(%error, "no se pudo guardar el estado del conector");
            }
        }
    }

    /// GitHub con un permiso que dura lo que la acción más larga.
    pub async fn github(&self) -> Result<GitHub> {
        let outcome = self.github_token().await;
        if outcome.is_err() {
            self.note_problem(GITHUB, &outcome);
        }
        GitHub::new(self.github.api.clone(), &outcome?)
    }

    async fn github_token(&self) -> Result<String> {
        let _turn = self.renewing.lock().await;
        let keys = self.keys(GITHUB)?.context("GitHub no está conectado. Se conecta en Ajustes › Conectores.")?;
        let now = Utc::now().timestamp();
        let Some(expires) = keys.expires.filter(|at| at - github::MARGIN < now) else { return Ok(keys.access) };
        let Some(refresh) = &keys.refresh else {
            return if expires > now { Ok(keys.access) } else { Err(NeedsLogin(String::new()).into()) };
        };
        let granted = github::refresh(&self.http, &self.github, refresh).await?;
        // El de antes ya no vale: se guarda el nuevo antes de usarlo.
        let keys = Keys {
            access: granted.access_token,
            refresh: granted.refresh_token.or(keys.refresh),
            expires: granted.expires_in.map(|seconds| now + seconds),
            client_secret: None,
        };
        self.secrets.set(&secret_name(GITHUB), &serde_json::to_string(&keys)?)?;
        Ok(keys.access)
    }

    /// Lo que vale ahora para una acción. Si el conector ya no está, no se puede usar.
    pub fn permission(&self, tool: &ConnectorTool) -> Permission {
        match self.find(&tool.connector) {
            Ok(saved) if saved.connected => saved.permission(&tool.info),
            _ => Permission::Block,
        }
    }

    pub fn account(&self, id: &str) -> String {
        self.find(id).map(|saved| saved.account).unwrap_or_default()
    }

    pub fn link(&self, folder: &Path) -> Option<Link> {
        self.state().folders.get(&folder.display().to_string()).cloned()
    }

    pub fn set_link(&self, folder: &Path, link: Link) -> Result<()> {
        self.change(|state| {
            state.folders.insert(folder.display().to_string(), link);
        })
    }

    /// Vuelve a preguntar qué sabe hacer cada servicio, sin hacer esperar a nadie.
    pub fn refresh_old(self: &Arc<Self>) {
        let old = |saved: &Saved| saved.checked_at.is_none_or(|at| (Utc::now() - at).num_hours() >= FRESH_HOURS);
        for saved in self.all().into_iter().filter(|saved| saved.connected && saved.id != GITHUB && saved.problem.is_empty() && old(saved)) {
            let this = Arc::clone(self);
            tokio::spawn(async move {
                let outcome = this.refresh_tools(&saved.id).await;
                this.note_problem(&saved.id, &outcome);
                if let Err(error) = outcome {
                    tracing::warn!(%error, connector = saved.id, "no se pudieron actualizar sus acciones");
                }
            });
        }
    }

    pub async fn refresh_tools(&self, id: &str) -> Result<()> {
        let saved = self.find(id)?;
        let token = self.token(&saved, None).await?;
        let tools = self.remote(&saved)?.tools(token.as_deref()).await?;
        self.edit(id, |saved| {
            saved.tools = tools;
            saved.checked_at = Some(Utc::now());
        })
    }

    /// Las acciones que se pueden usar, sin los conectores apagados.
    pub fn tools(&self, off: &[String]) -> Vec<ConnectorTool> {
        let mut found: Vec<ConnectorTool> = Vec::new();
        for saved in self.all().into_iter().filter(|saved| saved.connected && !off.contains(&saved.id)) {
            for info in self.known_tools(&saved) {
                let permission = saved.permission(&info);
                let visible: String = if saved.id == GITHUB {
                    info.name.clone()
                } else {
                    let name = info.name.strip_prefix(&format!("{}-", saved.id)).unwrap_or(&info.name);
                    let plain = |c: char| if c.is_ascii_alphanumeric() || c == '_' { c } else { '_' };
                    format!("{}__{}", saved.id, name.chars().map(plain).collect::<String>())
                };
                if permission != Permission::Block && !found.iter().any(|tool| tool.visible == visible) {
                    found.push(ConnectorTool { visible, connector: saved.id.clone(), label: saved.name.clone(), info, permission });
                }
            }
        }
        found
    }

    /// Nombres de los conectados y de los conocidos sin conectar que nombra el texto.
    pub fn names(&self, off: &[String], text: &str) -> (Vec<String>, Vec<String>) {
        let (mut ready, mut missing) = (Vec::new(), Vec::new());
        for saved in self.all() {
            if saved.connected && !off.contains(&saved.id) {
                ready.push(saved.name);
            } else if named(text, &saved.name) {
                missing.push(saved.name);
            }
        }
        (ready, missing)
    }

    /// Lo que tiene que saber quien contesta sin herramientas.
    pub fn chat_note(&self, off: &[String], text: &str) -> String {
        let (ready, missing) = self.names(off, text);
        let mut note = String::new();
        if !ready.is_empty() {
            note.push_str(&format!(
                "\n\nEl usuario ha conectado {}. Para leer o cambiar algo suyo ahí, responde únicamente <actuar/>.",
                ready.join(", ")
            ));
        }
        note + &missing_note(&missing)
    }

    /// `true` si pide hacer algo con un servicio conectado: va directo al agente.
    pub fn is_order(&self, text: &str) -> bool {
        use regex::Regex;
        use std::sync::LazyLock;
        static VERB: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?iu)\b(?:sube(?:la|lo|me)?|subir(?:la|lo)?|subas|publica(?:la|lo)?|publicar(?:la|lo)?|crea(?:me)?|crear|abre|abrir|busca(?:me)?|buscar|mira|mirar|revisa|revisar|lee(?:me)?|lista(?:me)?|dime|ens[eé][nñ]a(?:me)?|comprueba|comenta|une|fusiona|descarga(?:me)?|baja(?:me)?|a[nñ]ade|apunta|guarda|actualiza|corrige|arregla|resume(?:me)?|qu[eé] (?:tengo|hay)|push|create|open|list|show|merge|search|read)\b").unwrap()
        });
        // «¿Cómo se crea un repositorio en GitHub?» es una pregunta.
        static QUESTION: LazyLock<Regex> = LazyLock::new(|| {
            Regex::new(r"(?iu)^\W*(?:c[oó]mo|qu[eé] (?:es|son|significa)|por qu[eé]|para qu[eé]|cu[aá]nto cuesta|how|what is|why)\b").unwrap()
        });
        VERB.is_match(text) && !QUESTION.is_match(text) && self.names(&[], "").0.iter().any(|name| named(text, name))
    }
}

pub fn missing_note(missing: &[String]) -> String {
    if missing.is_empty() {
        return String::new();
    }
    format!(
        "\n\nNova puede usar {}, pero el usuario no lo tiene conectado aquí. Si hace falta para lo que pide, dile que lo \
         conecte en Ajustes › Conectores y que lo pida otra vez. No busques otra forma de entrar.",
        missing.join(", ")
    )
}

pub fn names_github(text: &str) -> bool {
    named(text, "GitHub")
}

fn named(text: &str, name: &str) -> bool {
    let text = text.to_lowercase();
    let word = |name: &str| {
        text.match_indices(name).any(|(at, _)| {
            let edge = |c: Option<char>| c.is_none_or(|c| !c.is_alphanumeric());
            edge(text[..at].chars().next_back()) && edge(text[at + name.len()..].chars().next())
        })
    };
    name.to_lowercase().split(" y ").any(word)
}

/// Las acciones que caben en las instrucciones, y cómo encontrar las demás.
pub fn describe(tools: &[ConnectorTool], task: &str, mut room: usize) -> Vec<String> {
    let mut ids: Vec<&str> = Vec::new();
    for tool in tools {
        if !ids.contains(&tool.connector.as_str()) {
            ids.push(&tool.connector);
        }
    }
    let of = |id: &str| tools.iter().filter(move |tool| tool.connector == id).collect::<Vec<_>>();
    // Los que nombra el encargo van primero.
    ids.sort_by_key(|id| !of(id).first().is_some_and(|tool| named(task, &tool.label)));
    let (mut lines, mut hidden) = (Vec::new(), Vec::new());
    for id in ids {
        let own = of(id);
        let text: Vec<String> = own.iter().map(|tool| tool.line()).collect();
        let size = text.iter().map(|line| crate::chat::estimate_tokens(line)).sum::<usize>();
        if size <= room {
            room -= size;
            lines.extend(text);
        } else {
            hidden.push(own[0].label.clone());
        }
    }
    if tools.iter().any(|tool| tool.connector != GITHUB) || !hidden.is_empty() {
        let more = if hidden.is_empty() {
            "da los argumentos completos de las acciones de tus conectores".to_string()
        } else {
            format!("busca qué se puede hacer con {} y con qué argumentos. Úsala antes de la primera acción", hidden.join(", "))
        };
        lines.push(format!("- {FIND} {{\"connector\":\"nombre\",\"search\":\"palabras, mejor en inglés\"}}: {more}."));
    }
    lines
}

/// Responde a `find_tools`.
pub fn search(tools: &[ConnectorTool], args: &Value) -> Result<String> {
    let wanted = args["connector"].as_str().unwrap_or_default().trim().to_lowercase();
    let own: Vec<&ConnectorTool> =
        tools.iter().filter(|tool| wanted.is_empty() || tool.connector == wanted || tool.label.to_lowercase() == wanted).collect();
    if own.is_empty() {
        let mut names: Vec<&str> = tools.iter().map(|tool| tool.label.as_str()).collect();
        names.dedup();
        bail!("No hay ningún conector «{wanted}». Hay estos: {}.", names.join(", "));
    }
    let query = args["search"].as_str().unwrap_or_default().to_lowercase();
    let words: Vec<&str> = query.split(|c: char| !c.is_alphanumeric()).filter(|word| word.chars().count() > 2).collect();
    let score = |tool: &ConnectorTool| {
        let (name, about) = (tool.visible.to_lowercase(), format!("{} {}", tool.info.title, tool.info.description).to_lowercase());
        words.iter().map(|word| if name.contains(word) { 3 } else { usize::from(about.contains(word)) }).sum::<usize>()
    };
    let mut best: Vec<(usize, &ConnectorTool)> = own.iter().map(|tool| (score(tool), *tool)).filter(|(score, _)| *score > 0).collect();
    best.sort_by_key(|(score, _)| std::cmp::Reverse(*score));
    best.truncate(4);
    let detail = |tool: &ConnectorTool| {
        if tool.connector == GITHUB {
            return tool.line();
        }
        format!("{}: {}\nArgumentos (JSON Schema): {}", tool.visible, clip(&tool.info.description, 900), clip(&tool.info.schema.to_string(), 3_000))
    };
    let mut text: Vec<String> = best.iter().map(|(_, tool)| detail(tool)).collect();
    let rest: Vec<&str> =
        own.iter().filter(|tool| !best.iter().any(|(_, other)| other.visible == tool.visible)).map(|tool| tool.visible.as_str()).collect();
    if !rest.is_empty() {
        text.push(format!("Otras acciones: {}. Pide su detalle con find_tools si alguna encaja.", rest.join(", ")));
    }
    Ok(text.join("\n\n"))
}


#[cfg(test)]
mod testing;
#[cfg(test)]
pub(crate) mod tests;

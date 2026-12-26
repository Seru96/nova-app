//! GitHub: su API y las acciones que Nova hace con ella.

use super::folders::{self, Local, Remote as Tree};
use super::remote::NeedsLogin;
use super::{Kind, ToolInfo};
use crate::tools::clip;
use anyhow::{bail, Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use futures_util::StreamExt;
use reqwest::header::{ACCEPT, AUTHORIZATION};
use reqwest::{Method, StatusCode};
use serde::Deserialize;
use serde_json::{json, Value};
use std::time::{Duration, Instant};
use tokio_util::sync::CancellationToken;

/// El ID de la aplicación de Nova en GitHub. Es público y lo comparten todos.
const CLIENT_ID: Option<&str> = Some("Ov23lioFKQg8Advjhc4f");
const SCOPES: &str = "repo workflow";
const MAX_DOWNLOAD: usize = 100_000_000;
/// Se renueva con tiempo de sobra para la acción más larga: esperar comprobaciones.
pub const MARGIN: i64 = 30 * 60;
/// Lo que se espera a que acaben las comprobaciones.
const CHECKS_WAIT: Duration = Duration::from_secs(12 * 60);

/// Dónde está GitHub. En las pruebas, en este equipo.
#[derive(Debug, Clone)]
pub struct Places {
    pub api: String,
    pub web: String,
    pub client_id: Option<String>,
}

impl Default for Places {
    fn default() -> Self {
        Self {
            api: "https://api.github.com".into(),
            web: "https://github.com".into(),
            client_id: CLIENT_ID.map(str::to_string),
        }
    }
}

const TOOLS: &[(&str, &str, Kind, &str)] = &[
    (
        "github_repos",
        "Ver tus repositorios",
        Kind::Read,
        "{\"search\":\"palabras opcionales\"}: lista los repositorios del usuario en GitHub, del más reciente al más antiguo.",
    ),
    (
        "github_read",
        "Leer archivos y carpetas",
        Kind::Read,
        "{\"repo\":\"dueño/nombre\",\"path\":\"src\",\"ref\":\"rama opcional\"}: lee un archivo o lista una carpeta. Sin «path», \
         resume el repositorio.",
    ),
    (
        "github_issues",
        "Leer incidencias y PR",
        Kind::Read,
        "{\"repo\":\"…\",\"type\":\"issue|pr\",\"state\":\"open|closed|all\",\"search\":\"…\"}: lista incidencias o PR. Con \
         \"number\":12 lee una entera, con sus comentarios.",
    ),
    (
        "github_checks",
        "Mirar las comprobaciones",
        Kind::Read,
        "{\"repo\":\"…\",\"pr\":12}: espera a que acaben las comprobaciones de una PR y dice si pasan. Si algo falla, trae el \
         final de su registro: corrige la causa en la carpeta, vuelve a publicar y mira otra vez. También admite \"ref\".",
    ),
    (
        "github_download",
        "Descargar un repositorio",
        Kind::Read,
        "{\"repo\":\"…\",\"ref\":\"rama opcional\"}: trae el repositorio a una carpeta de este equipo, para leerlo entero o \
         cambiarlo. Después se sube con github_publish.",
    ),
    (
        "github_publish",
        "Subir una carpeta",
        Kind::Write,
        "{\"path\":\"carpeta\",\"repo\":\"nombre\",\"title\":\"qué cambia\",\"body\":\"explicación\",\"private\":true}: sube una \
         carpeta entera de este equipo, sin que tengas que escribir sus archivos. La primera vez crea el repositorio, privado \
         salvo que el usuario lo pida público. Después abre una PR con lo que ha cambiado, o la actualiza si sigue abierta.",
    ),
    (
        "github_issue",
        "Crear o cambiar una incidencia",
        Kind::Write,
        "{\"repo\":\"…\",\"title\":\"…\",\"body\":\"…\"}: crea una incidencia. Con \"number\" cambia esa, y \"state\":\"closed\" \
         la cierra.",
    ),
    (
        "github_comment",
        "Comentar",
        Kind::Write,
        "{\"repo\":\"…\",\"number\":12,\"body\":\"…\"}: comenta en una incidencia o una PR.",
    ),
    (
        "github_merge",
        "Unir una PR",
        Kind::Danger,
        "{\"repo\":\"…\",\"pr\":12}: une una PR. Solo si el usuario lo pide.",
    ),
];

pub fn tools() -> Vec<ToolInfo> {
    TOOLS
        .iter()
        .map(|(name, title, kind, usage)| ToolInfo {
            name: name.to_string(),
            title: title.to_string(),
            description: usage.to_string(),
            schema: Value::Null,
            kind: *kind,
        })
        .collect()
}

// -------------------------------------------------------- Inicio de sesión ---

#[derive(Debug, Clone, Deserialize)]
pub struct Started {
    device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    expires_in: u64,
    #[serde(default)]
    interval: u64,
}

/// Un permiso. Si la aplicación de GitHub lo hace caducar, trae con qué renovarlo.
#[derive(Debug, Default, Deserialize)]
pub struct Granted {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_in: Option<i64>,
}

async fn form(http: &reqwest::Client, url: &str, fields: &[(&str, &str)]) -> Result<Value> {
    let response = http.post(url).header(ACCEPT, "application/json").form(fields).send().await;
    let response = response.map_err(|error| anyhow::anyhow!("no se pudo conectar con GitHub: {}", error.without_url()))?;
    response.json().await.context("respuesta inesperada de GitHub")
}

/// Pide un código para que el usuario lo escriba en la web de GitHub.
pub async fn start_login(http: &reqwest::Client, places: &Places) -> Result<Started> {
    let client = places.client_id.as_deref().context("Pega una clave de GitHub para conectarlo.")?;
    let reply = form(http, &format!("{}/login/device/code", places.web), &[("client_id", client), ("scope", SCOPES)]).await?;
    if let Some(error) = reply["error_description"].as_str().or(reply["error"].as_str()) {
        bail!("GitHub no ha dado un código: {error}");
    }
    let started: Started = serde_json::from_value(reply).context("respuesta inesperada de GitHub")?;
    // La página la abre el usuario: que sea la de GitHub.
    if !started.verification_uri.starts_with(&format!("{}/", places.web)) {
        bail!("GitHub ha dado una dirección que no es la suya.");
    }
    Ok(started)
}

pub async fn finish_login(http: &reqwest::Client, places: &Places, started: Started) -> Result<Granted> {
    let client = places.client_id.as_deref().unwrap_or_default();
    let mut pause = started.interval;
    let end = Instant::now() + Duration::from_secs(started.expires_in);
    while Instant::now() < end {
        tokio::time::sleep(Duration::from_secs(pause)).await;
        let fields = [
            ("client_id", client),
            ("device_code", started.device_code.as_str()),
            ("grant_type", "urn:ietf:params:oauth:grant-type:device_code"),
        ];
        // Un corte de red mientras el usuario escribe el código no lo echa a perder.
        let Ok(reply) = form(http, &format!("{}/login/oauth/access_token", places.web), &fields).await else { continue };
        if reply["access_token"].is_string() {
            return serde_json::from_value(reply).context("respuesta inesperada de GitHub");
        }
        match reply["error"].as_str() {
            Some("authorization_pending") => {}
            Some("slow_down") => pause = reply["interval"].as_u64().unwrap_or(pause + 5),
            Some("access_denied") => bail!("Has cancelado el permiso en GitHub."),
            Some("expired_token") => break,
            other => bail!("GitHub no ha dado el permiso: {}", reply["error_description"].as_str().or(other).unwrap_or("sin motivo")),
        }
    }
    bail!("El código ha caducado. Pulsa Conectar otra vez.")
}

/// Renueva el permiso. Los que se dieron con un código no necesitan el secreto.
pub async fn refresh(http: &reqwest::Client, places: &Places, token: &str) -> Result<Granted> {
    let client = places.client_id.as_deref().unwrap_or_default();
    let fields = [("client_id", client), ("grant_type", "refresh_token"), ("refresh_token", token)];
    let reply = form(http, &format!("{}/login/oauth/access_token", places.web), &fields).await?;
    // GitHub da los errores con un 200. Ninguno se arregla repitiendo.
    if let Some(error) = reply["error"].as_str() {
        tracing::warn!(error, "GitHub no renueva el permiso");
        return Err(NeedsLogin(String::new()).into());
    }
    serde_json::from_value(reply).context("respuesta inesperada de GitHub")
}

// -------------------------------------------------------------------- API ---

#[derive(Debug, thiserror::Error)]
#[error("{message}")]
struct Refused {
    status: StatusCode,
    message: String,
}

fn refused(error: &anyhow::Error, status: StatusCode) -> bool {
    error.downcast_ref::<Refused>().is_some_and(|refused| refused.status == status)
}

pub struct GitHub {
    http: reqwest::Client,
    api: String,
}

/// Lo que se va a subir, para enseñárselo antes al usuario.
pub struct Plan {
    pub repo: String,
    pub new: bool,
    pub private: bool,
    base: String,
    /// Sobre qué se escribe.
    head: String,
    /// La PR abierta que se actualiza.
    open: Option<(u64, String)>,
    files: Vec<Local>,
    deleted: Vec<String>,
    pub summary: String,
}

pub struct Published {
    pub text: String,
    pub link: folders::Link,
}

impl GitHub {
    pub fn new(api: String, token: &str) -> Result<Self> {
        let mut headers = reqwest::header::HeaderMap::new();
        let mut bearer = reqwest::header::HeaderValue::from_str(&format!("Bearer {}", token.trim())).context("Esa clave no es válida.")?;
        bearer.set_sensitive(true);
        headers.insert(AUTHORIZATION, bearer);
        headers.insert(ACCEPT, "application/vnd.github+json".parse()?);
        headers.insert("X-GitHub-Api-Version", "2022-11-28".parse()?);
        // Al seguir una redirección a otro sitio, reqwest quita el permiso.
        let http = reqwest::Client::builder()
            .default_headers(headers)
            .connect_timeout(Duration::from_secs(15))
            .timeout(Duration::from_secs(300))
            .user_agent(concat!("Nova/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self { http, api })
    }

    async fn send(&self, method: Method, path: &str, body: Option<&Value>) -> Result<reqwest::Response> {
        let mut request = self.http.request(method, format!("{}{path}", self.api));
        if let Some(body) = body {
            request = request.json(body);
        }
        let response =
            request.send().await.map_err(|error| anyhow::anyhow!("no se pudo conectar con GitHub: {}", error.without_url()))?;
        let status = response.status();
        if status.is_success() {
            return Ok(response);
        }
        if status == StatusCode::UNAUTHORIZED {
            return Err(NeedsLogin(String::new()).into());
        }
        let spent = response.headers().get("x-ratelimit-remaining").is_some_and(|left| left == "0") || status == StatusCode::TOO_MANY_REQUESTS;
        let reply: Value = response.json().await.unwrap_or_default();
        let detail = reply["errors"][0]["message"].as_str().map(|text| format!(" ({text})")).unwrap_or_default();
        let message = match status {
            _ if spent => "GitHub pide esperar: se han hecho demasiadas peticiones.".into(),
            StatusCode::NOT_FOUND => "No existe en GitHub, o tu cuenta no puede verlo.".into(),
            _ => format!("GitHub no lo ha hecho: {}{detail}", reply["message"].as_str().unwrap_or(status.as_str())),
        };
        Err(Refused { status, message }.into())
    }

    async fn get(&self, path: &str) -> Result<Value> {
        self.send(Method::GET, path, None).await?.json().await.context("respuesta inesperada de GitHub")
    }

    async fn write(&self, method: Method, path: &str, body: Value) -> Result<Value> {
        self.send(method, path, Some(&body)).await?.json().await.context("respuesta inesperada de GitHub")
    }

    pub async fn login(&self) -> Result<String> {
        let user = self.get("/user").await.context("GitHub no acepta esa clave")?;
        Ok(user["login"].as_str().context("GitHub no dice de quién es la clave")?.into())
    }

    /// `dueño/nombre`, a partir de lo que haya escrito el modelo.
    pub async fn full_name(&self, text: &str) -> Result<String> {
        let text = text.trim().trim_start_matches("https://github.com/").trim_end_matches('/').trim_end_matches(".git");
        let parts: Vec<&str> = text.split('/').collect();
        let fine = |part: &&str| {
            !part.is_empty() && !part.starts_with('.') && part.chars().all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
        };
        if parts.len() > 2 || !parts.iter().all(fine) {
            bail!("«{text}» no es un repositorio. Escríbelo como dueño/nombre.");
        }
        match parts[..] {
            [name] => Ok(format!("{}/{name}", self.login().await?)),
            _ => Ok(text.into()),
        }
    }

    /// Si lo que se escriba ahí lo puede leer cualquiera.
    pub async fn is_public(&self, repo: &str) -> Result<bool> {
        let repo = self.full_name(repo).await?;
        Ok(self.get(&format!("/repos/{repo}")).await?["private"].as_bool() != Some(true))
    }

    /// Hace una acción de solo lectura o una que ya se ha aprobado.
    pub async fn run(&self, name: &str, args: &Value, cancel: &CancellationToken) -> Result<String> {
        if name == "github_repos" {
            return self.repos(args["search"].as_str().unwrap_or_default()).await;
        }
        let repo = self.full_name(args["repo"].as_str().context("falta el argumento «repo»")?).await?;
        match name {
            "github_read" => self.read(&repo, text(args, "path"), text(args, "ref")).await,
            "github_issues" => match number(args, "number") {
                Some(number) => self.thread(&repo, number).await,
                None => self.threads(&repo, args).await,
            },
            "github_checks" => {
                let sha = match number(args, "pr").or(number(args, "number")) {
                    Some(pr) => self.get(&format!("/repos/{repo}/pulls/{pr}")).await?["head"]["sha"].as_str().unwrap_or_default().to_string(),
                    None => self.commit(&repo, text(args, "ref")).await?,
                };
                self.checks(&repo, &sha, cancel).await
            }
            "github_issue" => {
                let mut body = json!({});
                for field in ["title", "body", "state"] {
                    if let Some(value) = text(args, field) {
                        body[field] = value.into();
                    }
                }
                let issue = match number(args, "number") {
                    Some(number) => self.write(Method::PATCH, &format!("/repos/{repo}/issues/{number}"), body).await?,
                    None if body["title"].is_string() => self.write(Method::POST, &format!("/repos/{repo}/issues"), body).await?,
                    None => bail!("falta el argumento «title»"),
                };
                Ok(format!("Hecho: {} ({})", issue["html_url"].as_str().unwrap_or_default(), issue["state"].as_str().unwrap_or_default()))
            }
            "github_comment" => {
                let number = number(args, "number").context("falta el argumento «number»")?;
                let body = json!({ "body": text(args, "body").context("falta el argumento «body»")? });
                let comment = self.write(Method::POST, &format!("/repos/{repo}/issues/{number}/comments"), body).await?;
                Ok(format!("Comentado: {}", comment["html_url"].as_str().unwrap_or_default()))
            }
            "github_merge" => {
                let pr = number(args, "pr").or(number(args, "number")).context("falta el argumento «pr»")?;
                let found = self.get(&format!("/repos/{repo}/pulls/{pr}")).await?;
                // Se une justo lo que hay ahora, no lo que llegue mientras tanto.
                let body = json!({ "sha": found["head"]["sha"], "merge_method": "squash" });
                let place = format!("/repos/{repo}/pulls/{pr}/merge");
                match self.write(Method::PUT, &place, body.clone()).await {
                    // El repositorio puede admitir solo la unión normal.
                    Err(error) if refused(&error, StatusCode::METHOD_NOT_ALLOWED) => {
                        self.write(Method::PUT, &place, json!({ "sha": found["head"]["sha"] })).await?;
                    }
                    outcome => {
                        outcome?;
                    }
                }
                Ok(format!("PR {pr} unida en {repo}."))
            }
            _ => bail!("No existe la acción «{name}»."),
        }
    }

    async fn repos(&self, search: &str) -> Result<String> {
        let found = self.get("/user/repos?sort=pushed&per_page=100").await?;
        let search = search.to_lowercase();
        let lines: Vec<String> = found
            .as_array()
            .into_iter()
            .flatten()
            .filter(|repo| {
                let about = format!("{} {}", repo["full_name"].as_str().unwrap_or_default(), repo["description"].as_str().unwrap_or_default());
                about.to_lowercase().contains(&search)
            })
            .take(40)
            .map(|repo| {
                let kind = if repo["private"].as_bool() == Some(true) { "privado" } else { "público" };
                let about = repo["description"].as_str().map(|about| format!(": {}", clip(about, 100))).unwrap_or_default();
                format!("- {} ({kind}){about}", repo["full_name"].as_str().unwrap_or_default())
            })
            .collect();
        Ok(if lines.is_empty() { "No hay ningún repositorio así.".into() } else { lines.join("\n") })
    }

    async fn read(&self, repo: &str, path: Option<&str>, reference: Option<&str>) -> Result<String> {
        let query = reference.map(|reference| format!("?ref={}", encode(reference))).unwrap_or_default();
        let place = path.unwrap_or_default().trim_matches('/');
        if place.split('/').any(|part| part == "..") {
            bail!("La ruta no puede llevar «..».");
        }
        let mut summary = String::new();
        if place.is_empty() {
            let about = self.get(&format!("/repos/{repo}")).await?;
            summary = format!(
                "{repo}: {}\nRama principal: {}. PR e incidencias abiertas: {}. {}\n\n",
                about["description"].as_str().unwrap_or("sin descripción"),
                about["default_branch"].as_str().unwrap_or_default(),
                about["open_issues_count"],
                about["html_url"].as_str().unwrap_or_default(),
            );
        }
        let found = match self.get(&format!("/repos/{repo}/contents/{}{query}", encode_path(place))).await {
            Err(_) if place.is_empty() => return Ok(format!("{summary}El repositorio está vacío.")),
            found => found?,
        };
        if let Some(entries) = found.as_array() {
            let lines: Vec<String> = entries
                .iter()
                .map(|entry| {
                    let end = if entry["type"] == "dir" { "/" } else { "" };
                    format!("{}{end}", entry["path"].as_str().unwrap_or_default())
                })
                .collect();
            return Ok(format!("{summary}{}", lines.join("\n")));
        }
        let packed: String = found["content"].as_str().unwrap_or_default().split_whitespace().collect();
        if packed.is_empty() && found["size"].as_u64().unwrap_or_default() > 0 {
            bail!("El archivo es demasiado grande para leerlo así. Usa github_download.");
        }
        String::from_utf8(STANDARD.decode(packed)?).context("No es un archivo de texto. Usa github_download.")
    }

    async fn threads(&self, repo: &str, args: &Value) -> Result<String> {
        let kind = if text(args, "type") == Some("pr") { "pr" } else { "issue" };
        let state = match text(args, "state") {
            Some("closed") => " state:closed",
            Some("all") => "",
            _ => " state:open",
        };
        let words = text(args, "search").map(|words| format!("{words} ")).unwrap_or_default();
        let query = encode(&format!("{words}repo:{repo} type:{kind}{state}"));
        let found = self.get(&format!("/search/issues?q={query}&per_page=30&advanced_search=true")).await?;
        let lines: Vec<String> = found["items"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|item| {
                format!(
                    "- #{} {} ({}, de {})",
                    item["number"],
                    item["title"].as_str().unwrap_or_default(),
                    item["state"].as_str().unwrap_or_default(),
                    item["user"]["login"].as_str().unwrap_or_default()
                )
            })
            .collect();
        Ok(if lines.is_empty() { "No hay ninguna.".into() } else { lines.join("\n") })
    }

    async fn thread(&self, repo: &str, number: u64) -> Result<String> {
        let item = self.get(&format!("/repos/{repo}/issues/{number}")).await?;
        let mut out = format!(
            "#{number} {} ({}), de {}\n{}\n\n{}",
            item["title"].as_str().unwrap_or_default(),
            item["state"].as_str().unwrap_or_default(),
            item["user"]["login"].as_str().unwrap_or_default(),
            item["html_url"].as_str().unwrap_or_default(),
            clip(item["body"].as_str().unwrap_or("(sin texto)"), 6_000)
        );
        if item["pull_request"].is_object() {
            let files = self.get(&format!("/repos/{repo}/pulls/{number}/files?per_page=60")).await?;
            out.push_str("\n\nCambios:");
            for file in files.as_array().into_iter().flatten() {
                let patch = clip(file["patch"].as_str().unwrap_or_default(), 1_200);
                out.push_str(&format!("\n--- {} (+{} −{})\n{patch}", file["filename"].as_str().unwrap_or_default(), file["additions"], file["deletions"]));
            }
        }
        let mut comments = self.get(&format!("/repos/{repo}/issues/{number}/comments?per_page=50")).await?.as_array().cloned().unwrap_or_default();
        if item["pull_request"].is_object() {
            // Los que están puestos sobre una línea del código.
            comments.extend(self.get(&format!("/repos/{repo}/pulls/{number}/comments?per_page=50")).await?.as_array().cloned().unwrap_or_default());
        }
        for comment in &comments {
            let place = comment["path"].as_str().map(|path| format!(" en {path}")).unwrap_or_default();
            out.push_str(&format!(
                "\n\n{}{place}: {}",
                comment["user"]["login"].as_str().unwrap_or_default(),
                clip(comment["body"].as_str().unwrap_or_default(), 1_500)
            ));
        }
        Ok(out)
    }

    async fn commit(&self, repo: &str, reference: Option<&str>) -> Result<String> {
        let reference = reference.unwrap_or("HEAD");
        let found = self.get(&format!("/repos/{repo}/commits/{}", encode(reference))).await?;
        Ok(found["sha"].as_str().context("respuesta inesperada de GitHub")?.into())
    }

    // ------------------------------------------------------ Comprobaciones ---

    /// Espera a que acaben. Al subir algo tardan unos segundos en aparecer.
    async fn checks(&self, repo: &str, sha: &str, cancel: &CancellationToken) -> Result<String> {
        let start = Instant::now();
        loop {
            let runs = self.get(&format!("/repos/{repo}/commits/{sha}/check-runs?per_page=100")).await?;
            let runs = runs["check_runs"].as_array().cloned().unwrap_or_default();
            let status = self.get(&format!("/repos/{repo}/commits/{sha}/status")).await?;
            let statuses = status["statuses"].as_array().cloned().unwrap_or_default();
            let pending: Vec<&str> = runs
                .iter()
                .filter(|run| run["status"] != "completed")
                .map(|run| run["name"].as_str().unwrap_or_default())
                .chain(statuses.iter().filter(|status| status["state"] == "pending").map(|status| status["context"].as_str().unwrap_or_default()))
                .collect();
            let none = runs.is_empty() && statuses.is_empty();
            if none && start.elapsed() > Duration::from_secs(20) {
                return Ok("Este repositorio no tiene comprobaciones automáticas, así que no hay nada que esperar.".into());
            }
            if !none && pending.is_empty() {
                return self.verdict(repo, &runs, &statuses).await;
            }
            if start.elapsed() > CHECKS_WAIT {
                return Ok(format!("Todavía no han acabado: {}. Díselo al usuario y termina.", pending.join(", ")));
            }
            let pause = Duration::from_secs(if none { 5 } else { 15 });
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                () = cancel.cancelled() => bail!(crate::model_engine::CANCELLED),
            }
        }
    }

    async fn verdict(&self, repo: &str, runs: &[Value], statuses: &[Value]) -> Result<String> {
        let good = |run: &&Value| matches!(run["conclusion"].as_str(), Some("success" | "neutral" | "skipped"));
        let (passed, failed): (Vec<&Value>, Vec<&Value>) = runs.iter().partition(good);
        let other: Vec<&Value> = statuses.iter().filter(|status| status["state"] != "success").collect();
        if failed.is_empty() && other.is_empty() {
            return Ok(format!("Pasan todas las comprobaciones ({}).", passed.len() + statuses.len()));
        }
        let mut out = format!("Fallan {} comprobaciones. Pasan {}.", failed.len() + other.len(), passed.len() + statuses.len() - other.len());
        for run in failed.iter().take(3) {
            out.push_str(&format!("\n\n«{}»: {}", run["name"].as_str().unwrap_or_default(), run["conclusion"].as_str().unwrap_or_default()));
            let log = match run["app"]["slug"].as_str() {
                Some("github-actions") => self.log(repo, &run["id"]).await.ok(),
                _ => None,
            };
            let summary = || run["output"]["summary"].as_str().map(|text| clip(text, 2_000));
            if let Some(text) = log.or_else(summary) {
                out.push_str(&format!("\n{text}"));
            }
        }
        for status in other {
            out.push_str(&format!("\n\n«{}»: {}", status["context"].as_str().unwrap_or_default(), status["description"].as_str().unwrap_or_default()));
        }
        Ok(out)
    }

    async fn log(&self, repo: &str, job: &Value) -> Result<String> {
        let response = self.send(Method::GET, &format!("/repos/{repo}/actions/jobs/{job}/logs"), None).await?;
        let bytes = limited(response, 20_000_000).await?;
        Ok(useful_log(&String::from_utf8_lossy(&bytes)))
    }

    // ------------------------------------------------------------- Carpetas ---

    pub async fn archive(&self, repo: &str, reference: Option<&str>) -> Result<(Vec<u8>, folders::Link, Tree)> {
        let about = self.get(&format!("/repos/{repo}")).await?;
        let base = about["default_branch"].as_str().context("respuesta inesperada de GitHub")?.to_string();
        let commit = self.commit(repo, Some(reference.unwrap_or(&base))).await?;
        let tree = self.tree(repo, &commit).await?;
        let response = self.send(Method::GET, &format!("/repos/{repo}/zipball/{commit}"), None).await?;
        let bytes = limited(response, MAX_DOWNLOAD).await?;
        Ok((bytes, folders::Link { repo: repo.into(), base, commit, ..Default::default() }, tree))
    }

    async fn tree(&self, repo: &str, commit: &str) -> Result<Tree> {
        let found = self.get(&format!("/repos/{repo}/git/trees/{commit}?recursive=1")).await?;
        if found["truncated"].as_bool() == Some(true) {
            bail!("El repositorio tiene demasiados archivos para manejarlo desde aquí.");
        }
        let entry = |entry: &Value| {
            let field = |name: &str| entry[name].as_str().map(str::to_string);
            Some((field("path")?, folders::Entry { sha: field("sha")?, mode: field("mode")? }))
        };
        Ok(found["tree"].as_array().into_iter().flatten().filter(|item| item["type"] == "blob").filter_map(entry).collect())
    }

    async fn head(&self, repo: &str, branch: &str) -> Result<String> {
        let found = self.get(&format!("/repos/{repo}/git/ref/heads/{}", encode_path(branch))).await?;
        Ok(found["object"]["sha"].as_str().context("respuesta inesperada de GitHub")?.into())
    }

    /// Mira qué ha cambiado y qué haría falta, sin tocar nada en GitHub.
    pub async fn plan(&self, repo: &str, private: bool, link: Option<&folders::Link>, local: folders::Scan) -> Result<Plan> {
        let link = link.filter(|link| link.repo.eq_ignore_ascii_case(repo));
        let about = match self.get(&format!("/repos/{repo}")).await {
            Ok(about) => about,
            Err(error) if refused(&error, StatusCode::NOT_FOUND) && link.is_none() => {
                let count = local.files.len();
                let summary = format!("Repositorio nuevo, {}, con {count} archivos:\n{}", visibility(private), listing(&local.files, &[]));
                let files = local.files;
                return Ok(Plan { repo: repo.into(), new: true, private, base: String::new(), head: String::new(), open: None, files, deleted: Vec::new(), summary });
            }
            Err(error) => return Err(error),
        };
        // El nombre puede haber cambiado, y los permisos de escritura se saben ya.
        let repo = about["full_name"].as_str().unwrap_or(repo).to_string();
        if about["permissions"]["push"].as_bool() == Some(false) {
            bail!("Tu cuenta no puede escribir en {repo}.");
        }
        let private = about["private"].as_bool().unwrap_or(true);
        let base = about["default_branch"].as_str().context("respuesta inesperada de GitHub")?.to_string();
        let mut open = None;
        if let Some((number, branch)) = link.and_then(|link| Some((link.pr?, link.branch.clone()?))) {
            let pr = self.get(&format!("/repos/{repo}/pulls/{number}")).await?;
            if pr["state"] == "open" {
                open = Some((number, branch));
            }
        }
        let head = match self.head(&repo, open.as_ref().map_or(base.as_str(), |(_, branch)| branch)).await {
            Ok(head) => head,
            // 409: está vacío, y hay que darle un primer archivo.
            Err(error) if refused(&error, StatusCode::CONFLICT) => String::new(),
            Err(error) => return Err(error),
        };
        let there = if head.is_empty() { Tree::new() } else { self.tree(&repo, &head).await? };
        let before = match link {
            Some(link) if link.commit == head => there.clone(),
            Some(link) => self.tree(&repo, &link.commit).await?,
            None => there.clone(),
        };
        let folders::Changes { files, deleted } = folders::changes(local, &before, link)?;
        let moved = |path: &String| before.get(path).map(|entry| &entry.sha) != there.get(path).map(|entry| &entry.sha);
        // Si en GitHub ya está igual, no hay choque.
        let files: Vec<Local> = files.into_iter().filter(|file| there.get(&file.path).is_none_or(|entry| entry.sha != file.sha || entry.mode != file.mode)).collect();
        let deleted: Vec<String> = deleted.into_iter().filter(|path| there.contains_key(path)).collect();
        let clash: Vec<&str> = files.iter().map(|file| &file.path).chain(&deleted).filter(|path| moved(path)).map(String::as_str).take(10).collect();
        if !clash.is_empty() {
            bail!(
                "En GitHub han cambiado los mismos archivos que aquí: {}. No se sube para no pisar ese trabajo. Descarga el \
                 repositorio otra vez con github_download, repite ahí tus cambios y publica esa carpeta.",
                clash.join(", ")
            );
        }
        if files.is_empty() && deleted.is_empty() {
            let place = open.map(|(number, _)| format!(" La PR es https://github.com/{repo}/pull/{number}")).unwrap_or_default();
            bail!("No hay cambios que subir: en {repo} ya está todo igual.{place}");
        }
        let how = match &open {
            Some((number, _)) => format!("Se añade a la PR {number}, que sigue abierta."),
            None if head.is_empty() => "El repositorio está vacío.".into(),
            None => format!("Se abre una PR. «{base}» no cambia hasta que la unas."),
        };
        let summary = format!("{repo}, {}. {how}\n{}", visibility(private), listing(&files, &deleted));
        Ok(Plan { repo, new: false, private, base, head, open, files, deleted, summary })
    }

    /// Sube lo planeado. Lo que hay en GitHub nunca se pisa: si ha cambiado, falla.
    pub async fn publish(&self, plan: Plan, title: &str, body: &str) -> Result<Published> {
        let Plan { repo, new, private, mut base, mut head, open, files, deleted, .. } = plan;
        let first = new || head.is_empty();
        if new {
            let (owner, name) = repo.split_once('/').context("falta el dueño del repositorio")?;
            let place = if owner.eq_ignore_ascii_case(&self.login().await?) { "/user/repos".into() } else { format!("/orgs/{owner}/repos") };
            // Con un primer archivo, porque en uno vacío no se puede escribir.
            let made = self.write(Method::POST, &place, json!({ "name": name, "private": private, "auto_init": true })).await?;
            base = made["default_branch"].as_str().unwrap_or("main").into();
        } else if first {
            let body = json!({ "message": "Primer archivo", "content": "" });
            self.write(Method::PUT, &format!("/repos/{repo}/contents/.gitkeep"), body).await?;
        }
        if first {
            // Recién creado, tarda un momento en estar listo.
            let mut tries = 0;
            head = loop {
                match self.head(&repo, &base).await {
                    Ok(head) => break head,
                    Err(error) if tries >= 8 => return Err(error),
                    Err(_) => tries += 1,
                }
                tokio::time::sleep(Duration::from_millis(700)).await;
            };
        }
        let mut entries = Vec::new();
        for file in &files {
            let mut entry = json!({ "path": file.path, "mode": file.mode, "type": "blob" });
            match std::str::from_utf8(&file.data) {
                Ok(text) => entry["content"] = text.into(),
                Err(_) => {
                    let blob = json!({ "content": STANDARD.encode(&file.data), "encoding": "base64" });
                    entry["sha"] = self.write(Method::POST, &format!("/repos/{repo}/git/blobs"), blob).await?["sha"].clone();
                }
            }
            entries.push(entry);
        }
        entries.extend(deleted.iter().map(|path| json!({ "path": path, "mode": "100644", "type": "blob", "sha": null })));
        let mut tree = json!({ "tree": entries });
        if !first {
            tree["base_tree"] = head.clone().into();
        }
        let tree = self.write(Method::POST, &format!("/repos/{repo}/git/trees"), tree).await?;
        let message = if body.is_empty() { title.to_string() } else { format!("{title}\n\n{body}") };
        let commit = json!({ "message": message, "tree": tree["sha"], "parents": [head] });
        let commit = self.write(Method::POST, &format!("/repos/{repo}/git/commits"), commit).await?;
        let commit = commit["sha"].as_str().context("respuesta inesperada de GitHub")?.to_string();
        let mut link = folders::Link { repo: repo.clone(), base: base.clone(), commit: commit.clone(), ..Default::default() };

        let update = json!({ "sha": commit, "force": false });
        if first {
            self.write(Method::PATCH, &format!("/repos/{repo}/git/refs/heads/{}", encode_path(&base)), update).await?;
            return Ok(Published { text: format!("Subido a https://github.com/{repo} ({}).", visibility(private)), link });
        }
        if let Some((number, branch)) = open {
            self.write(Method::PATCH, &format!("/repos/{repo}/git/refs/heads/{}", encode_path(&branch)), update).await?;
            (link.pr, link.branch) = (Some(number), Some(branch));
            return Ok(Published { text: format!("PR actualizada: https://github.com/{repo}/pull/{number}. Mira ahora sus comprobaciones con github_checks."), link });
        }
        let name = format!("nova/{}", crate::builder::app::slug(title));
        let mut branch = name.clone();
        for number in 2.. {
            let created = self.write(Method::POST, &format!("/repos/{repo}/git/refs"), json!({ "ref": format!("refs/heads/{branch}"), "sha": commit })).await;
            match created {
                // Ya hay una rama con ese nombre.
                Err(error) if refused(&error, StatusCode::UNPROCESSABLE_ENTITY) && number < 30 => branch = format!("{name}-{number}"),
                outcome => {
                    outcome?;
                    break;
                }
            }
        }
        let pr = json!({ "title": title, "head": branch, "base": base, "body": body });
        let pr = self.write(Method::POST, &format!("/repos/{repo}/pulls"), pr).await.with_context(|| format!("Los cambios están en la rama «{branch}», pero no se ha abierto la PR"))?;
        (link.pr, link.branch) = (pr["number"].as_u64(), Some(branch));
        let url = pr["html_url"].as_str().unwrap_or_default();
        Ok(Published { text: format!("PR abierta: {url}. Mira ahora sus comprobaciones con github_checks."), link })
    }
}

async fn limited(response: reqwest::Response, most: usize) -> Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut stream = response.bytes_stream();
    while let Some(chunk) = stream.next().await {
        bytes.extend_from_slice(&chunk.context("se cortó la descarga")?);
        if bytes.len() > most {
            bail!("Ocupa demasiado para traerlo aquí.");
        }
    }
    Ok(bytes)
}

fn visibility(private: bool) -> &'static str {
    if private { "privado" } else { "PÚBLICO: lo puede ver cualquiera" }
}

fn listing(files: &[Local], deleted: &[String]) -> String {
    const SHOWN: usize = 60;
    let lines: Vec<String> =
        files.iter().map(|file| format!("+ {}", file.path)).chain(deleted.iter().map(|path| format!("− {path} (se borra)"))).collect();
    let more = lines.len().saturating_sub(SHOWN);
    let end = if more > 0 { format!("\n… y {more} más") } else { String::new() };
    lines[..lines.len().min(SHOWN)].join("\n") + &end
}

/// Lo que explica el fallo: las líneas de error y el final.
fn useful_log(log: &str) -> String {
    // Cada línea empieza por la hora: «2026-12-26T10:00:00.1234567Z ».
    let lines: Vec<&str> = log
        .lines()
        .map(|line| match line.split_once(' ') {
            Some((time, rest)) if time.ends_with('Z') && time.contains('T') => rest,
            _ => line,
        })
        .filter(|line| !line.trim().is_empty() && !line.starts_with("##[group]") && !line.starts_with("##[endgroup]"))
        .collect();
    // Tras el primer `##[error]` solo queda la limpieza.
    let end = lines.iter().position(|line| line.starts_with("##[error]")).map_or(lines.len(), |at| at + 1);
    let from = end.saturating_sub(70);
    clip(&lines[from..end].join("\n"), 5_000)
}

fn text<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args[name].as_str().map(str::trim).filter(|text| !text.is_empty())
}

fn number(args: &Value, name: &str) -> Option<u64> {
    args[name].as_u64().or_else(|| args[name].as_str()?.trim().trim_start_matches('#').parse().ok())
}

fn encode(text: &str) -> String {
    use percent_encoding::{utf8_percent_encode, AsciiSet, NON_ALPHANUMERIC};
    const UNSAFE: AsciiSet = NON_ALPHANUMERIC.remove(b'-').remove(b'_').remove(b'.').remove(b'~');
    utf8_percent_encode(text, &UNSAFE).to_string()
}

fn encode_path(path: &str) -> String {
    path.split('/').map(encode).collect::<Vec<_>>().join("/")
}



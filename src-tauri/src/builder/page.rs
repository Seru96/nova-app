//! Prueba las páginas de una app en el motor web del sistema, en una ventana que
//! no se ve. Así una app web se comprueba sin tener que instalar nada.

use super::versions::SKIPPED;
use anyhow::{bail, Result};
use async_trait::async_trait;
use serde::Deserialize;
use std::collections::HashMap;
use std::path::{Component, Path, PathBuf};
use std::sync::{LazyLock, Mutex};
use tokio_util::sync::CancellationToken;

pub const TESTS: &str = "pruebas.js";
pub const SCHEME: &str = "prueba";

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PageTest {
    pub name: String,
    pub error: Option<String>,
}

#[derive(Debug, Clone, Default, PartialEq, Deserialize)]
#[serde(default)]
pub struct PageReport {
    pub done: bool,
    pub errors: Vec<String>,
    pub warnings: Vec<String>,
    pub tests: Vec<PageTest>,
}

/// Quien sabe abrir la página. En las pruebas de Nova no hay ventanas.
#[async_trait]
pub trait PageRunner: Send + Sync {
    /// `None` si aquí no se pueden probar páginas.
    async fn run(&self, root: &Path, cancel: &CancellationToken) -> Result<Option<PageReport>>;
}

pub struct NoPages;

#[async_trait]
impl PageRunner for NoPages {
    async fn run(&self, _root: &Path, _cancel: &CancellationToken) -> Result<Option<PageReport>> {
        Ok(None)
    }
}

/// Las carpetas que se están probando ahora, por una clave que nadie más conoce.
static SITES: LazyLock<Mutex<HashMap<String, PathBuf>>> = LazyLock::new(Mutex::default);

pub struct Site(pub String);

impl Site {
    pub fn open(root: &Path) -> Result<Self> {
        let key = uuid::Uuid::new_v4().simple().to_string();
        SITES.lock().unwrap().insert(key.clone(), root.canonicalize()?);
        Ok(Self(key))
    }
}

impl Drop for Site {
    fn drop(&mut self) {
        SITES.lock().unwrap().remove(&self.0);
    }
}

/// La página no sale a internet: solo ve su carpeta.
pub const POLICY: &str = "default-src 'self' data: blob: 'unsafe-inline' 'unsafe-eval'; object-src 'none'; form-action 'none'";

fn media(path: &Path) -> &'static str {
    match path.extension().map(|extension| extension.to_string_lossy().to_lowercase()).as_deref() {
        Some("html" | "htm") => "text/html; charset=utf-8",
        Some("js" | "mjs") => "text/javascript; charset=utf-8",
        Some("css") => "text/css; charset=utf-8",
        Some("json" | "webmanifest") => "application/json",
        Some("svg") => "image/svg+xml",
        Some("png") => "image/png",
        Some("jpg" | "jpeg") => "image/jpeg",
        Some("gif") => "image/gif",
        Some("webp") => "image/webp",
        Some("ico") => "image/x-icon",
        Some("woff2") => "font/woff2",
        Some("woff") => "font/woff",
        Some("ttf") => "font/ttf",
        Some("mp3") => "audio/mpeg",
        Some("wav") => "audio/wav",
        Some("ogg") => "audio/ogg",
        Some("txt" | "md" | "csv") => "text/plain; charset=utf-8",
        _ => "application/octet-stream",
    }
}

fn host_page(tests: Option<String>) -> String {
    // Un «</script>» dentro de una prueba cerraría el programa antes de tiempo.
    let tests = serde_json::json!(tests).to_string().replace('<', "\\u003c").replace('\u{2028}', "\\u2028").replace('\u{2029}', "\\u2029");
    format!(
        "<!doctype html><meta charset=\"utf-8\"><body style=\"margin:0\"><script>window.__novaTests = {tests};</script>\
         <script>{}</script></body>",
        include_str!("page_host.js")
    )
}

/// Pone el vigilante delante de cualquier programa de la página.
fn watched(html: &str) -> String {
    const FRAME: &str = include_str!("page_frame.js");
    let lines = FRAME.matches('\n').count();
    let script = format!("<script>{}</script>", FRAME.replace("const MINE = 0;", &format!("const MINE = {lines};")));
    static HEAD: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)<head\b[^>]*>").unwrap());
    static START: LazyLock<regex::Regex> = LazyLock::new(|| regex::Regex::new(r"(?i)<!doctype[^>]*>|<html\b[^>]*>").unwrap());
    let at = HEAD.find(html).or_else(|| START.find_iter(html).last()).map_or(0, |found| found.end());
    format!("{}{script}{}", &html[..at], &html[at..])
}

/// Lo que pide la ventana de pruebas: `/<clave>/` o `/<clave>/app/<archivo>`.
pub fn serve(path: &str) -> Option<(&'static str, Vec<u8>)> {
    let (key, rest) = path.trim_start_matches('/').split_once('/')?;
    let root = SITES.lock().unwrap().get(key).cloned()?;
    if rest.is_empty() {
        let tests = std::fs::read_to_string(root.join(TESTS)).ok();
        return Some(("text/html; charset=utf-8", host_page(tests).into_bytes()));
    }
    let name = percent_decode(rest.strip_prefix("app/")?)?;
    let inside = Path::new(&name);
    let plain = inside.components().all(|part| match part {
        Component::Normal(part) => !SKIPPED.contains(&part.to_string_lossy().as_ref()),
        _ => false,
    });
    if !plain {
        return None;
    }
    let file = root.join(inside).canonicalize().ok().filter(|file| file.starts_with(&root) && file.is_file())?;
    let bytes = std::fs::read(&file).ok()?;
    let kind = media(&file);
    if kind.starts_with("text/html") {
        return Some((kind, watched(&String::from_utf8_lossy(&bytes)).into_bytes()));
    }
    Some((kind, bytes))
}

fn percent_decode(text: &str) -> Option<String> {
    let mut bytes = Vec::with_capacity(text.len());
    let mut rest = text.as_bytes().iter();
    while let Some(&byte) = rest.next() {
        if byte != b'%' {
            bytes.push(byte);
            continue;
        }
        let hex = [*rest.next()?, *rest.next()?];
        bytes.push(u8::from_str_radix(std::str::from_utf8(&hex).ok()?, 16).ok()?);
    }
    String::from_utf8(bytes).ok()
}

/// El resultado, contado para quien programa.
impl PageReport {
    pub fn problems(&self) -> Vec<String> {
        let failed = self.tests.iter().filter_map(|test| test.error.as_ref().map(|error| format!("Prueba «{}»: {error}", test.name)));
        self.errors.iter().map(|error| format!("Página: {error}")).chain(failed).collect()
    }
}

pub fn read_report(reply: &str) -> Result<PageReport> {
    // `eval_with_callback` devuelve JSON, y dentro va el JSON del informe.
    let Ok(text) = serde_json::from_str::<String>(reply) else { bail!("la página no contesta") };
    Ok(serde_json::from_str(&text)?)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_the_folder_being_tested_is_served() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("app");
        std::fs::create_dir_all(root.join(".nova")).unwrap();
        std::fs::write(root.join("index.html"), "<!doctype html><html><head><title>x</title></head></html>").unwrap();
        std::fs::write(root.join("mi estilo.css"), "a{}").unwrap();
        std::fs::write(root.join(TESTS), "test('</script>', () => {})").unwrap();
        std::fs::write(root.join(".nova/app.json"), "{}").unwrap();
        std::fs::write(folder.path().join("secreto.txt"), "no").unwrap();
        let site = Site::open(&root).unwrap();
        let get = |path: &str| serve(&format!("/{}/{path}", site.0));
        let page = String::from_utf8(get("app/index.html").unwrap().1).unwrap();
        assert!(page.starts_with("<!doctype html><html><head><script>") && page.contains("<title>x</title>"));
        assert_eq!(get("app/mi%20estilo.css").unwrap().0, "text/css; charset=utf-8");
        assert!(String::from_utf8(get("").unwrap().1).unwrap().contains(r"\u003c/script>"));
        for path in ["app/../../secreto.txt", "app/%2e%2e/secreto.txt", "app/.nova/app.json", "app/falta.js", "otra"] {
            assert!(get(path).is_none(), "{path}");
        }
        let key = site.0.clone();
        drop(site);
        assert!(serve(&format!("/{key}/")).is_none());
    }
}

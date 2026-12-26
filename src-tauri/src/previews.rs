//! Cómo se ve en Nova cada archivo de texto, y páginas de varios archivos
//! reunidas en uno solo: la vista previa no tiene acceso ni a la red ni al disco.

use crate::protocol::ArtifactKind;
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use regex::{Captures, Regex};
use std::path::{Path, PathBuf};
use std::sync::LazyLock;
use url::Url;

/// Un texto más largo no se enseña: tardaría en llegar al móvil.
pub const MAX_TEXT_BYTES: usize = 1_000_000;
/// Lo que pueden sumar las hojas de estilo, los programas y las imágenes de una página.
const MAX_PARTS_BYTES: usize = 3_000_000;

fn extension(path: &Path) -> String {
    path.extension().map(|extension| extension.to_string_lossy().to_lowercase()).unwrap_or_default()
}

/// Tipo y lenguaje con los que se enseña, o `None` si no es un formato conocido.
pub fn kind_of(path: &Path) -> Option<(ArtifactKind, Option<&'static str>)> {
    use ArtifactKind::{Code, Diagram, Document, Html};
    Some(match extension(path).as_str() {
        "html" | "htm" => (Html, None),
        "svg" => (Diagram, Some("svg")),
        "mmd" | "mermaid" => (Diagram, Some("mermaid")),
        "md" | "markdown" => (Document, None),
        "txt" | "log" => (Code, None),
        "csv" => (Code, Some("csv")),
        "tsv" => (Code, Some("tsv")),
        "json" => (Code, Some("json")),
        "xml" => (Code, Some("xml")),
        "yaml" | "yml" => (Code, Some("yaml")),
        "toml" => (Code, Some("toml")),
        "css" => (Code, Some("css")),
        "js" | "mjs" | "cjs" => (Code, Some("javascript")),
        "jsx" => (Code, Some("jsx")),
        "ts" => (Code, Some("typescript")),
        "tsx" => (Code, Some("tsx")),
        "py" => (Code, Some("python")),
        "rs" => (Code, Some("rust")),
        "swift" => (Code, Some("swift")),
        "java" => (Code, Some("java")),
        "kt" => (Code, Some("kotlin")),
        "go" => (Code, Some("go")),
        "c" | "h" => (Code, Some("c")),
        "cpp" | "hpp" | "cc" => (Code, Some("cpp")),
        "cs" => (Code, Some("csharp")),
        "php" => (Code, Some("php")),
        "rb" => (Code, Some("ruby")),
        "sql" => (Code, Some("sql")),
        "sh" => (Code, Some("bash")),
        "ps1" => (Code, Some("powershell")),
        _ => return None,
    })
}

pub fn is_page(path: &Path) -> bool {
    matches!(kind_of(path), Some((ArtifactKind::Html, _)))
}

fn media_type(path: &Path) -> Option<&'static str> {
    Some(match extension(path).as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        "avif" => "image/avif",
        "svg" => "image/svg+xml",
        "ico" => "image/x-icon",
        "woff2" => "font/woff2",
        "woff" => "font/woff",
        "ttf" => "font/ttf",
        "otf" => "font/otf",
        "mp3" => "audio/mpeg",
        "m4a" => "audio/mp4",
        "wav" => "audio/wav",
        "ogg" => "audio/ogg",
        "mp4" => "video/mp4",
        "webm" => "video/webm",
        _ => return None,
    })
}

/// Puede formar parte de una página.
pub fn is_page_part(path: &Path) -> bool {
    matches!(extension(path).as_str(), "css" | "js" | "mjs") || media_type(path).is_some()
}

static LINK: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<link\b[^>]*>").unwrap());
static SCRIPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<script\b([^>]*)>\s*</script\s*>").unwrap());
static MEDIA: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)(<(?:img|source|audio|video)\b[^>]*?\ssrc\s*=\s*)(?:"([^"]*)"|'([^']*)')"#).unwrap()
});
static CSS_URL: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)url\(\s*['"]?([^'")]+)['"]?\s*\)"#).unwrap());
static ATTRIBUTE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?s)([a-zA-Z-]+)(?:\s*=\s*(?:"([^"]*)"|'([^']*)'|([^\s"'>]+)))?"#).unwrap());

fn attribute(tag: &str, name: &str) -> Option<String> {
    ATTRIBUTE.captures_iter(tag).find(|found| found[1].eq_ignore_ascii_case(name)).map(|found| {
        (2..5).find_map(|group| found.get(group)).map(|value| value.as_str().to_string()).unwrap_or_default()
    })
}

/// Lee los archivos que acompañan a una página, sin salir de su carpeta.
struct Parts<'a> {
    root: PathBuf,
    allowed: &'a dyn Fn(&Path) -> bool,
    left: usize,
}

impl Parts<'_> {
    /// `from` es el archivo que menciona la dirección.
    fn read(&mut self, from: &Path, address: &str) -> Option<(PathBuf, Vec<u8>)> {
        let base = Url::from_file_path(from).ok()?;
        let url = base.join(&address.trim().replace("&amp;", "&")).ok()?;
        // Una dirección como «//equipo/x» abriría en Windows una conexión de red.
        if url.scheme() != "file" || url.host().is_some() {
            return None;
        }
        // Los enlaces simbólicos se resuelven antes de comprobar la carpeta.
        let path = url.to_file_path().ok()?.canonicalize().ok()?;
        if !path.starts_with(&self.root) || !is_page_part(&path) || !(self.allowed)(&path) {
            return None;
        }
        let data = std::fs::metadata(&path).ok()?;
        if !data.is_file() || data.len() > self.left as u64 {
            return None;
        }
        let bytes = std::fs::read(&path).ok()?;
        self.left = self.left.saturating_sub(bytes.len());
        Some((path, bytes))
    }

    fn media(&mut self, from: &Path, address: &str) -> Option<String> {
        let (path, bytes) = self.read(from, address)?;
        Some(format!("data:{};base64,{}", media_type(&path)?, STANDARD.encode(bytes)))
    }

    fn style(&mut self, page: &Path, address: &str) -> Option<String> {
        let (path, bytes) = self.read(page, address).filter(|(path, _)| extension(path) == "css")?;
        let text = String::from_utf8_lossy(&bytes).replace("</style", "<\\/style");
        let text = CSS_URL.replace_all(&text, |found: &Captures| match self.media(&path, &found[1]) {
            Some(data) => format!("url(\"{data}\")"),
            None => found[0].to_string(),
        });
        Some(text.into_owned())
    }

    fn script(&mut self, page: &Path, address: &str) -> Option<String> {
        let (_, bytes) = self.read(page, address).filter(|(path, _)| matches!(extension(path).as_str(), "js" | "mjs"))?;
        Some(String::from_utf8_lossy(&bytes).replace("</script", "<\\/script"))
    }
}

/// `bundle` sin leer nada delicado ni los datos de la propia Nova.
pub fn own_bundle(page: &Path, html: &str, workspace: &Path, data_dir: &Path) -> Option<String> {
    let real = |path: &Path| crate::tools::clean_path(&path.canonicalize().unwrap_or_else(|_| path.to_path_buf()));
    let (workspace, data) = (real(workspace), real(data_dir));
    let root = if page.starts_with(&workspace) { &workspace } else { page.parent()? };
    bundle(page, html, root, &|part| {
        let part = crate::tools::clean_path(part);
        let in_workspace = workspace != data && workspace.starts_with(&data) && part.starts_with(&workspace);
        !crate::tools::is_sensitive(&part) && (in_workspace || !part.starts_with(&data))
    })
}

/// La página con sus estilos, programas e imágenes dentro, o `None` si no usa
/// ningún archivo suyo. Solo se leen archivos de `root` que `allowed` admita.
pub fn bundle(page: &Path, html: &str, root: &Path, allowed: &dyn Fn(&Path) -> bool) -> Option<String> {
    let mut parts = Parts { root: root.canonicalize().ok()?, allowed, left: MAX_PARTS_BYTES };
    // Primero las imágenes: un programa puede llevar escritas etiquetas parecidas.
    let text = MEDIA.replace_all(html, |found: &Captures| {
        let address = found.get(2).or(found.get(3)).map_or("", |address| address.as_str());
        match parts.media(page, address) {
            Some(data) => format!("{}\"{data}\"", &found[1]),
            None => found[0].to_string(),
        }
    });
    let mut deferred = String::new();
    let text = SCRIPT.replace_all(&text, |found: &Captures| {
        let tag = &found[1];
        let Some(code) = attribute(tag, "src").and_then(|address| parts.script(page, &address)) else {
            return found[0].to_string();
        };
        if attribute(tag, "type").is_some_and(|kind| kind.eq_ignore_ascii_case("module")) {
            return format!("<script type=\"module\">{code}</script>");
        }
        let script = format!("<script>{code}</script>");
        if attribute(tag, "defer").is_some() {
            // Dentro de la página, «defer» no hace nada: se pone al final.
            deferred.push_str(&script);
            return String::new();
        }
        script
    });
    let mut text = LINK
        .replace_all(&text, |found: &Captures| {
            let tag = &found[0];
            let sheet = attribute(tag, "rel").is_some_and(|rel| rel.to_lowercase().split_whitespace().any(|word| word == "stylesheet"));
            let style = attribute(tag, "href").filter(|_| sheet).and_then(|address| parts.style(page, &address));
            match style {
                Some(style) => {
                    let media = attribute(tag, "media").map(|media| format!(" media=\"{media}\"")).unwrap_or_default();
                    format!("<style{media}>{style}</style>")
                }
                None => tag.to_string(),
            }
        })
        .into_owned();
    if !deferred.is_empty() {
        let end = text.to_ascii_lowercase().rfind("</body>").unwrap_or(text.len());
        text.insert_str(end, &deferred);
    }
    (text != html).then_some(text)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site() -> tempfile::TempDir {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, content: &[u8]| {
            let path = folder.path().join(name);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, content).unwrap();
        };
        write("secreto.png", b"no");
        write("web/css/estilo.css", b"body{background:url('../img/fondo.png')}");
        write("web/img/fondo.png", b"hola");
        write("web/app.js", b"const fin = '</script>';");
        write("web/notas.txt", b"privado");
        folder
    }

    #[test]
    fn a_page_carries_its_own_files() {
        let site = site();
        let root = site.path().join("web");
        let html = "<html><head><link rel=\"stylesheet\" href=\"css/estilo.css?v=2\">\
                    <script defer src='./app.js'></script></head><body><img alt=x src=\"img/fondo.png\"><p>Fin</p></body></html>";
        let page = bundle(&root.join("index.html"), html, &root, &|_| true).unwrap();
        assert!(page.contains("<style>body{background:url(\"data:image/png;base64,aG9sYQ==\")}</style>"), "{page}");
        assert!(page.contains("src=\"data:image/png;base64,aG9sYQ==\""), "{page}");
        // El programa aplazado va detrás del contenido y no se cierra antes de tiempo.
        assert!(page.ends_with("<p>Fin</p><script>const fin = '<\\/script>';</script></body></html>"), "{page}");
    }

    #[test]
    fn a_page_cannot_take_other_files() {
        let site = site();
        let root = site.path().join("web");
        for address in ["../secreto.png", "notas.txt", "https://example.com/a.png", "//equipo/a.png", "falta.png", "/etc/passwd"] {
            let html = format!("<img src=\"{address}\"><script src=\"{address}\"></script>");
            assert_eq!(bundle(&root.join("index.html"), &html, &root, &|_| true), None, "{address}");
        }
        let html = "<img src=\"img/fondo.png\">";
        assert_eq!(bundle(&root.join("index.html"), html, &root, &|_| false), None);
    }

    #[test]
    fn each_file_has_its_view() {
        assert_eq!(kind_of(Path::new("a/VENTAS.CSV")), Some((ArtifactKind::Code, Some("csv"))));
        assert_eq!(kind_of(Path::new("logo.svg")), Some((ArtifactKind::Diagram, Some("svg"))));
        assert_eq!(kind_of(Path::new("datos.bin")), None);
        assert!(is_page(Path::new("index.htm")) && !is_page_part(Path::new("clave.txt")));
    }
}

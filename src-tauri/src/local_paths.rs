//! Las rutas y el nombre de usuario del ordenador no salen a internet. Los
//! modelos se inventan direcciones con ellos, como
//! `https://nova.ai/user/ana.gil/Library/foto.png`, y abrirlas los entregaría.

use percent_encoding::percent_decode_str;
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

/// Nombres de cuenta que no dicen quién es nadie y salen en muchas direcciones.
const COMMON: &[&str] = &[
    "admin", "administrador", "administrator", "default", "guest", "home", "invitado", "mac", "nova", "owner", "public",
    "root", "runner", "test", "ubuntu", "user", "users", "usuario", "windows",
];

/// Sitios que solo existen en el disco de alguien.
static ON_DISK: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"file:/|(^|[^a-z0-9])[a-z]:/[^/]|/library/(application support|containers|mobile documents|caches)/|/appdata/(local|roaming)/")
        .expect("patrón fijo y probado")
});

/// Minúsculas, sin códigos `%2F` y con las barras de internet.
fn plain(text: &str) -> String {
    let mut text = text.to_string();
    // Una ruta puede venir codificada dos veces.
    for _ in 0..3 {
        text = percent_decode_str(&text).decode_utf8_lossy().into_owned();
    }
    text.replace('\\', "/").replace('+', " ").to_lowercase()
}

/// `word` aparece entero, no como parte de otra palabra.
fn has_word(text: &str, word: &str) -> bool {
    text.match_indices(word).any(|(at, _)| {
        !text[..at].ends_with(char::is_alphanumeric) && !text[at + word.len()..].starts_with(char::is_alphanumeric)
    })
}

/// La ruta de una carpeta, sin la letra de la unidad y con al menos dos niveles.
fn folder(path: &Path) -> Option<String> {
    let path = plain(&path.to_string_lossy());
    let path = path.split_once(':').map_or(path.as_str(), |(_, rest)| rest).trim_matches('/');
    path.contains('/').then(|| path.to_string())
}

/// Si unas palabras llevan una ruta de este ordenador.
pub fn has_path(text: &str, folders: &[&Path]) -> bool {
    let text = plain(text);
    ON_DISK.is_match(&text) || folders.iter().filter_map(|path| folder(path)).any(|path| has_word(&text, &path))
}

/// Si una dirección lleva una ruta de este ordenador o el nombre de su usuario.
/// La primera carpeta es la personal.
pub fn in_address(url: &str, folders: &[&Path]) -> bool {
    let name = folders.first().and_then(|home| home.file_name()).map(|name| plain(&name.to_string_lossy()));
    has_path(url, folders)
        || name.is_some_and(|name| {
            name.chars().count() > 3 && !COMMON.contains(&name.as_str()) && has_word(&plain(url), &name)
        })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn local_paths_are_recognised_inside_addresses() {
        let folders = [Path::new("/Users/ana.gil"), Path::new("/Volumes/Datos/Nova")];
        for url in [
            "https://nova.ai/user/ana.gil/Library/vela.png",
            "https://nova.ai/ana.gil/vela.png",
            "https://x.com/?f=%2FUsers%2Fana.gil%2Fa.txt",
            "https://x.com/?f=%252FUsers%252FAna.Gil%252Fa.txt",
            "https://x.com/Volumes/Datos/Nova/a.png",
            "https://x.com/C:/Users/otro/a.png",
            "https://x.com/?f=C%3A%5CDatos%5Ca.png",
            "https://x.com/Library/Application%20Support/com.nova/a.png",
            "https://ana.gil.example.com/",
        ] {
            assert!(in_address(url, &folders), "{url}");
        }
        for url in [
            "https://es.wikipedia.org/wiki/Vela",
            "https://x.com/users/123/library/a.png",
            "https://x.com/ana.gilabert",
            "https://x.com:8080/a?q=a:b",
            "https://x.com/es/home/",
        ] {
            assert!(!in_address(url, &folders), "{url}");
        }
        // Un nombre corriente solo cuenta con la carpeta entera.
        let folders = [Path::new("/home/user")];
        assert!(!in_address("https://x.com/user/1", &folders));
        assert!(in_address("https://x.com/home/user/a.png", &folders));
        // Buscar el nombre de alguien sí se puede; una ruta suya, no.
        let folders = [Path::new("/Users/ana.gil")];
        assert!(!has_path("ana.gil github", &folders));
        assert!(has_path("error en /Users/ana.gil/Nova/a.txt", &folders));
    }
}

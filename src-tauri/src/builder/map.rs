//! El mapa del código: qué hay en cada archivo. Lo saca Nova leyéndolo, no el
//! modelo, así que nunca cuenta algo que no esté.

use super::versions;
use regex::Regex;
use std::path::Path;
use std::sync::LazyLock;

const MAX_NAMES: usize = 24;

static SCRIPT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s{0,4}(?:export\s+)?(?:default\s+)?(?:(?:async\s+)?function\s*\*?\s*([\w$]+\s*\([^)\n]{0,60}\))|(class\s+[\w$]+)|(?:const|let|var)\s+([\w$]+)\s*=\s*(?:async\s*)?(?:function\b|\([^)\n]{0,60}\)\s*=>|[\w$]+\s*=>))")
        .unwrap()
});
static STATE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^(?:export\s+)?((?:const|let|var)\s+[\w$]+)\s*=").unwrap());
static PYTHON: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^(?:    )?(?:async\s+)?(def\s+\w+\s*\([^)\n]{0,60}\)|class\s+\w+)").unwrap());
static OTHER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s{0,4}(?:pub(?:\([^)]*\))?\s+|public\s+|private\s+|static\s+|async\s+|final\s+)*((?:fn|func|struct|enum|trait|impl|class|interface|protocol|type)\s+[\w<>]+)").unwrap()
});
static IDS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)<([a-z][\w-]*)\b[^>]*?\sid\s*=\s*["']([^"']+)["']"#).unwrap());
static PARTS: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r#"(?i)<(?:script|link)\b[^>]*?\s(?:src|href)\s*=\s*["']([^"']+)["']"#).unwrap());
static SELECTORS: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?m)^\s*([.#][\w-]+)[^{}\n]*\{").unwrap());

fn names(name: &str, text: &str) -> Vec<String> {
    let first = |regex: &Regex| -> Vec<String> {
        regex
            .captures_iter(text)
            .filter_map(|found| found.iter().skip(1).flatten().next().map(|part| part.as_str().trim().to_string()))
            .collect()
    };
    let mut found = match name.rsplit_once('.').map_or("", |(_, extension)| extension) {
        "js" | "mjs" | "cjs" | "ts" | "tsx" | "jsx" => {
            let functions = first(&SCRIPT);
            let state = first(&STATE).into_iter().filter(|item| {
                let word = item.rsplit(' ').next().unwrap_or_default();
                !functions.iter().any(|function| function == word)
            });
            state.chain(functions.iter().cloned()).collect()
        }
        "py" => first(&PYTHON),
        "html" | "htm" => {
            let ids = IDS.captures_iter(text).map(|found| format!("{}#{}", found[1].to_lowercase(), &found[2]));
            let parts = PARTS.captures_iter(text).map(|found| format!("carga {}", &found[1]));
            parts.chain(ids).collect()
        }
        "css" => first(&SELECTORS),
        "rs" | "swift" | "go" | "java" | "kt" | "cs" => first(&OTHER),
        _ => Vec::new(),
    };
    let mut seen = std::collections::HashSet::new();
    found.retain(|item| seen.insert(item.clone()));
    found
}

/// Una línea por archivo. Si no cabe, se quedan los nombres de archivo.
pub fn draw(root: &Path, room: usize) -> String {
    let files = versions::files(root);
    if files.is_empty() {
        return "(todavía no hay archivos)".into();
    }
    let mut lines = Vec::new();
    for (name, path) in &files {
        let Ok(text) = std::fs::read_to_string(path) else {
            lines.push((format!("- {name}"), String::new()));
            continue;
        };
        let mut found = names(name, &text);
        let extra = found.len().saturating_sub(MAX_NAMES);
        found.truncate(MAX_NAMES);
        let mut detail = found.join(", ");
        if extra > 0 {
            detail.push_str(&format!(" y {extra} más"));
        }
        let detail = if detail.is_empty() { detail } else { format!(": {detail}") };
        lines.push((format!("- {name} ({} líneas)", text.lines().count()), detail));
    }
    let mut left = room.saturating_sub(lines.iter().map(|(head, _)| head.chars().count() + 1).sum());
    let mut drawn = String::new();
    for (head, detail) in lines {
        if drawn.chars().count() + head.chars().count() > room && !drawn.is_empty() {
            drawn.push_str("- … y más archivos: usa search_files");
            break;
        }
        drawn.push_str(&head);
        let size = detail.chars().count();
        if size <= left {
            left -= size;
            drawn.push_str(&detail);
        }
        drawn.push('\n');
    }
    drawn.trim_end().into()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_map_says_what_is_in_each_file() {
        let folder = tempfile::tempdir().unwrap();
        let write = |name: &str, text: &str| std::fs::write(folder.path().join(name), text).unwrap();
        write("index.html", r#"<link rel="stylesheet" href="estilo.css"><ul class="x" id="lista"></ul><script src="app.js"></script>"#);
        write("app.js", "let tareas = [];\nfunction pintar(lista) {\n  const x = 1;\n}\nconst borrar = (id) => {};\nclass Caja {}\n");
        write("app.py", "class A:\n    def b(self):\n        pass\nasync def c(x): pass\n");
        write("estilo.css", ".tarea { color: red }\n");
        let map = draw(folder.path(), usize::MAX);
        assert!(map.contains("- app.js (6 líneas): let tareas, pintar(lista), borrar, class Caja"), "{map}");
        assert!(map.contains("carga estilo.css, carga app.js, ul#lista"), "{map}");
        assert!(map.contains("class A, def b(self), def c(x)"), "{map}");
        assert!(map.contains(".tarea"), "{map}");
        let short = draw(folder.path(), 100);
        assert!(short.contains("app.js") && !short.contains("let tareas"), "{short}");
    }
}

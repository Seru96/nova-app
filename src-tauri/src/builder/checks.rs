//! Comprobar una app de verdad: que se lee, que compila, que pasa sus pruebas y
//! que la página funciona. Lo decide lo que hay en la carpeta, no el modelo.

use super::page::TESTS;
use super::{versions, BASE_STYLE};
use crate::shell;
use crate::tools::{clip, ToolContext};
use anyhow::Result;
use regex::Regex;
use serde_json::{json, Value};
use std::collections::BTreeSet;
use std::path::Path;
use std::sync::LazyLock;
use std::time::Duration;

const SYNTAX_TIME: Duration = Duration::from_secs(20);
const MAX_PROBLEMS: usize = 8;

#[derive(Debug, Default)]
pub struct Checked {
    pub problems: Vec<String>,
    /// Lo que conviene mejorar, sin que impida seguir.
    pub warnings: Vec<String>,
    /// Lo que no se ha podido comprobar en este equipo.
    pub untested: Vec<String>,
    /// Pruebas que han pasado, por su nombre.
    pub passed: BTreeSet<String>,
}

impl Checked {
    pub fn ok(&self) -> bool {
        self.problems.is_empty()
    }

    pub fn text(&self) -> String {
        let mut text = if self.ok() {
            match self.passed.len() {
                0 => "Todo lo comprobado está bien.".to_string(),
                1 => "Todo bien. Ha pasado 1 prueba.".to_string(),
                passed => format!("Todo bien. Han pasado {passed} pruebas."),
            }
        } else {
            let shown = self.problems.iter().take(MAX_PROBLEMS).map(|problem| format!("- {problem}\n")).collect::<String>();
            let extra = self.problems.len().saturating_sub(MAX_PROBLEMS);
            let more = if extra > 0 { format!("- … y {extra} más\n") } else { String::new() };
            format!("Hay {} problemas:\n{shown}{more}", self.problems.len()).trim_end().to_string()
        };
        for (title, items) in [("Mejorable", &self.warnings), ("Sin comprobar", &self.untested)] {
            for item in items {
                text.push_str(&format!("\n{title}: {item}"));
            }
        }
        text
    }
}

static SCRIPT: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"(?is)<script\b([^>]*)>").unwrap());
static ADDRESS: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?is)<(script|link|img|source|audio|video|iframe)\b[^>]*?\s(?:src|href)\s*=\s*["']([^"']+)["']"#).unwrap()
});
static MODULE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?i)type\s*=\s*["']?module"#).unwrap());
static UNFINISHED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r"(?i)(?://|#|/\*|<!--)\s*(?:\.\.\.|…|TODO\b|FIXME\b|(?:aquí (?:va|iría)|(?:el )?resto (?:del|de la|de los)|(?:the )?rest of (?:the )?|existing code|código (?:existente|anterior)|igual que antes|same as before|implementar (?:esto|más tarde|luego)))",
    )
    .unwrap()
});

/// Un trozo sin escribir, o un «el resto sigue igual», en vez del código.
pub fn unfinished(text: &str) -> Option<(usize, String)> {
    text.lines().enumerate().find(|(_, line)| UNFINISHED.is_match(line)).map(|(n, line)| (n + 1, clip(line.trim(), 100)))
}

static IMPORT: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r#"(?m)^\s*(?:import\s+(?:[\w{*][^;\n]*\sfrom\s+)?["']|export\s+(?:default|const|let|var|async|function|class|\{)|(?:const|let|var)\s[^=\n]+=\s*require\()"#).unwrap()
});

static OWN_TEST: LazyLock<Regex> = LazyLock::new(|| Regex::new(r#"(?m)^\s*(?:async\s+)?function\s+(?:test|it)\s*\(\s*(["'`])"#).unwrap());
static OWN_HELPER: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(r"(?m)^\s*(?:(?:async\s+)?function\s+|(?:const|let|var)\s+)(test|click|type|press|text|count|visible|wait|reload|answer|expect)\s*[(=]").unwrap()
});

/// Los dos tropiezos de los modelos pequeños en `pruebas.js`: declarar cada prueba
/// como una función y volver a escribir las ayudas de Nova.
fn wrong_tests(name: &str, text: &str) -> Option<String> {
    if name != TESTS {
        return None;
    }
    let line = |end: usize| text[..end].lines().count();
    if let Some(found) = OWN_TEST.find(text) {
        return Some(format!(
            "{name}, línea {}: sobra «function». Cada prueba es una llamada: test(\"nombre\", async () => {{ … }}); Corrígelo en todas.",
            line(found.end())
        ));
    }
    let found = OWN_HELPER.captures(text)?;
    Some(format!("{name}, línea {}: no definas «{}», ya existe. Borra esa parte y úsala sin más.", line(found.get(1)?.end()), &found[1]))
}

static BORROWED: LazyLock<Regex> = LazyLock::new(|| {
    Regex::new(
        r#"(?m)^[ \t]*(?:import\s+(?:[\w{*][^;"'\n]*\sfrom\s+)?["'][^"'\n]+["']|(?:const|let|var)\s+(?:(?:\{[^}]*\}|\w+)\s*=\s*require\([^)\n]*\)|\{[^}]*\}\s*=\s*(?:window|globalThis)))[ \t]*;?[ \t]*(?:\n|$)"#,
    )
    .unwrap()
});

static INSIDE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"(?m)^([ \t]*)expect\((.+?)((?:\.not)?\.to[A-Z]\w*)\((.*)\)\);?[ \t]*$").unwrap());

/// Quita lo que va detrás de una página, y de `pruebas.js` lo que sobra siempre: traer las ayudas de Nova, que ya están,
/// y el «function» delante de cada prueba. También cierra bien `expect(x.toBe(y))`. Corregirlo el modelo le cuesta minutos.
pub fn tidy(root: &Path, name: &str, mut text: String) -> String {
    // Un modelo pequeño escribe a veces los demás archivos detrás de la página, y se verían en ella.
    if let Some(end) = text.rfind("</html>").filter(|_| name.ends_with(".html")) {
        text.truncate(end + "</html>".len());
        text.push('\n');
        return text;
    }
    if name != TESTS || root.join("package.json").exists() {
        return text;
    }
    let text = BORROWED.replace_all(&text, "");
    let text = OWN_TEST.replace_all(&text, "test($1");
    INSIDE.replace_all(&text, |found: &regex::Captures| {
        let even = found[2].matches('(').count() == found[2].matches(')').count();
        if even { format!("{}expect({}){}({});", &found[1], &found[2], &found[3], &found[4]) } else { found[0].to_string() }
    })
    .into_owned()
}

/// Lo que ya se sabe que no va a funcionar al leer un archivo, sin ejecutarlo.
pub fn known_mistake(root: &Path, name: &str, text: &str) -> Option<String> {
    needs_modules(root, name, text).or_else(|| wrong_tests(name, text))
}

/// Un programa de una página que solo funcionaría con un servidor o con Node.
fn needs_modules(root: &Path, name: &str, text: &str) -> Option<String> {
    let page = name.ends_with(".js") && root.join("index.html").exists() && !root.join("package.json").exists();
    let found = IMPORT.find(text).filter(|_| page)?;
    let line = text[..found.end()].lines().count();
    Some(format!(
        "{name}, línea {line}: quita import, export y require. Al abrir la página con doble clic no funcionan. Declara las \
         funciones sin más y carga cada archivo con <script src=\"…\"></script> en index.html, en orden."
    ))
}

fn page_problems(root: &Path, name: &str, html: &str) -> Vec<String> {
    let mut found = Vec::new();
    if SCRIPT.captures_iter(html).any(|tag| MODULE.is_match(&tag[1])) {
        found.push(format!("{name}: quita type=\"module\". Al abrir el archivo con doble clic no funciona. Usa programas normales."));
    }
    let styled = html.contains("<style") || html.contains("stylesheet");
    if name == "index.html" && !styled && root.join(BASE_STYLE).exists() {
        found.push(format!("{name}: no carga ningún estilo. Pon en <head>: <link rel=\"stylesheet\" href=\"{BASE_STYLE}\">"));
    }
    for tag in ADDRESS.captures_iter(html) {
        let (kind, address) = (tag[1].to_lowercase(), tag[2].trim());
        if address.starts_with("http:") || address.starts_with("https:") || address.starts_with("//") {
            found.push(format!("{name}: carga «{address}» de internet. La app tiene que funcionar sin conexión."));
            continue;
        }
        if address.starts_with(['#', '/']) || address.contains(':') || address.contains(['{', '$']) {
            continue;
        }
        let plain = address.split(['?', '#']).next().unwrap_or_default();
        let base = root.join(name);
        if !plain.is_empty() && !base.parent().unwrap_or(root).join(plain).exists() {
            found.push(format!("{name}: carga «{plain}», que no existe ({kind})."));
        }
    }
    found
}

/// Errores que se ven sin ejecutar nada de la app.
async fn syntax(root: &Path, files: &[(String, std::path::PathBuf)], context: &ToolContext<'_>, checked: &mut Checked) -> Result<()> {
    let has_page = files.iter().any(|(name, _)| name == "index.html");
    let mut python = Vec::new();
    for (name, path) in files {
        let extension = name.rsplit_once('.').map_or("", |(_, extension)| extension);
        if !["html", "htm", "js", "mjs", "cjs", "css", "json", "py", "ts", "tsx", "jsx", "rs", "swift", "go"].contains(&extension) {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(path) else {
            checked.problems.push(format!("{name}: no es un texto en UTF-8."));
            continue;
        };
        if let Some((line, code)) = unfinished(&text) {
            checked.problems.push(format!("{name}, línea {line}: está sin terminar («{code}»). Escribe el código completo."));
        }
        checked.problems.extend(known_mistake(root, name, &text));
        match extension {
            "json" => {
                if let Err(error) = serde_json::from_str::<Value>(&text) {
                    checked.problems.push(format!("{name}: no es JSON válido: {error}"));
                }
            }
            "html" | "htm" => checked.problems.extend(page_problems(root, name, &text)),
            "py" => python.push(path.display().to_string()),
            // Los de una página los comprueba la propia página.
            "js" | "mjs" | "cjs" if !has_page => {
                if let Ok(node) = shell::find_program("node") {
                    let output = shell::output(&node, &["--check".into(), path.display().to_string()], root, SYNTAX_TIME, context.cancel).await?;
                    if output.code != Some(0) {
                        checked.problems.push(format!("{name}: {}", clip(output.text.trim_start_matches("[stderr]\n"), 500)));
                    }
                }
            }
            _ => {}
        }
    }
    if !python.is_empty() {
        const READ: &str = "import ast,sys\nbad=0\nfor p in sys.argv[1:]:\n    try:\n        ast.parse(open(p,encoding='utf-8').read(),p)\n    except SyntaxError as e:\n        bad=1\n        print(f'{p}, línea {e.lineno}: {e.msg}: {(e.text or \"\").strip()}')\nsys.exit(bad)";
        if let Some((_, program)) = python_program() {
            let args: Vec<String> = ["-c".to_string(), READ.to_string()].into_iter().chain(python).collect();
            let output = shell::output(&program, &args, root, SYNTAX_TIME, context.cancel).await?;
            if output.code != Some(0) {
                checked.problems.push(clip(&output.text, 800));
            }
        }
    }
    Ok(())
}

/// En Windows, `python3` suele ser solo el acceso directo de la Microsoft Store, que no ejecuta nada.
pub(super) fn python_program() -> Option<(&'static str, std::path::PathBuf)> {
    let names = if cfg!(windows) { ["python", "py", "python3"] } else { ["python3", "python", "py"] };
    let found = names.iter().filter_map(|name| Some((*name, shell::find_program(name).ok()?)));
    let found: Vec<_> = found.collect();
    let real = |(_, path): &&(&str, std::path::PathBuf)| std::fs::metadata(path).is_ok_and(|file| file.len() > 0);
    found.iter().find(real).or(found.first()).cloned()
}

/// Ejecuta una orden de la app con los permisos de siempre.
async fn command(line: &str, program: &str, context: &ToolContext<'_>, checked: &mut Checked) -> Result<Option<String>> {
    if shell::find_program(program).is_err() {
        checked.untested.push(format!("«{line}», porque {program} no está instalado en este equipo."));
        return Ok(None);
    }
    match context.command(&json!({ "command": line })).await {
        Ok(output) => Ok(Some(output)),
        Err(_) if context.cancel.is_cancelled() => anyhow::bail!(crate::model_engine::CANCELLED),
        Err(error) => {
            checked.problems.push(format!("«{line}» falla: {}", clip(&format!("{error:#}"), 2_500)));
            Ok(None)
        }
    }
}

pub async fn run(root: &Path, context: &ToolContext<'_>) -> Result<Checked> {
    let mut checked = Checked::default();
    let files = versions::files(root);
    if files.is_empty() {
        checked.problems.push("La carpeta de la app está vacía.".into());
        return Ok(checked);
    }
    syntax(root, &files, context, &mut checked).await?;
    // Con errores a la vista, ejecutar solo añade ruido.
    if !checked.ok() {
        return Ok(checked);
    }
    let has = |name: &str| files.iter().any(|(file, _)| file == name);

    if has("package.json") {
        let package: Value = serde_json::from_str(&std::fs::read_to_string(root.join("package.json"))?)?;
        let needs = ["dependencies", "devDependencies"].iter().any(|kind| package[*kind].as_object().is_some_and(|list| !list.is_empty()));
        let ready = !needs || root.join("node_modules").exists() || command("npm install", "npm", context, &mut checked).await?.is_some();
        if ready {
            for script in ["build", "test"] {
                if package["scripts"][script].is_string() {
                    let line = if script == "test" { "npm test".into() } else { format!("npm run {script}") };
                    if let Some(output) = command(&line, "npm", context, &mut checked).await? {
                        checked.passed.extend(named_tests(&output));
                    }
                }
            }
        }
    }
    if has("Cargo.toml") {
        if let Some(output) = command("cargo test", "cargo", context, &mut checked).await? {
            checked.passed.extend(named_tests(&output));
        }
    }
    if has("go.mod") {
        command("go vet ./... && go test ./...", "go", context, &mut checked).await?;
    }
    if has("Package.swift") {
        command("swift build", "swift", context, &mut checked).await?;
    }
    let python = files.iter().any(|(name, _)| name.ends_with(".py"));
    let tests = files.iter().any(|(name, _)| {
        let file = name.rsplit('/').next().unwrap_or(name);
        file.starts_with("test") && file.ends_with(".py")
    });
    if python && tests {
        let program = python_program().map_or("python", |(name, _)| name);
        if let Some(output) = command(&format!("{program} -m unittest -v"), program, context, &mut checked).await? {
            checked.passed.extend(named_tests(&output));
        }
    } else if python {
        checked.problems.push("Faltan las pruebas: escribe test_*.py con unittest.".into());
    }
    if has("index.html") && !has("package.json") {
        if files.iter().any(|(name, _)| name.ends_with(".js")) && !has(TESTS) {
            checked.problems.push(format!("Falta {TESTS}, con las pruebas de lo que hace la página."));
        }
        match context.brain.pages.run(root, context.cancel).await? {
            Some(report) => {
                checked.problems.extend(explained(root, report.problems()));
                checked.warnings.extend(report.warnings.iter().map(|warning| clip(warning, 200)));
                checked.passed.extend(report.tests.into_iter().filter(|test| test.error.is_none()).map(|test| test.name));
            }
            None => checked.untested.push("La página, porque este equipo no puede abrir la ventana de pruebas.".into()),
        }
    }
    Ok(checked)
}

/// El archivo no se puede leer, así que nada de él funciona.
pub const UNREADABLE: &str = "SyntaxError";

/// Los fallos de la página, los dos primeros con las líneas de las que hablan. Si un archivo
/// no se puede leer, lo demás es consecuencia y solo distrae.
fn explained(root: &Path, mut problems: Vec<String>) -> Vec<String> {
    static PLACE: LazyLock<Regex> = LazyLock::new(|| Regex::new(r"\(([^()\s]+\.(?:js|html)), línea (\d+)\)").unwrap());
    if problems.iter().any(|problem| problem.contains(UNREADABLE)) {
        problems.retain(|problem| problem.contains(UNREADABLE));
    }
    let tests = std::fs::read_to_string(root.join(TESTS)).unwrap_or_default();
    let mut shown = 0;
    for problem in &mut problems {
        *problem = clip(problem, 400);
        let lines = PLACE.captures(problem).filter(|_| shown < 2).and_then(|place| {
            let text = std::fs::read_to_string(root.join(&place[1])).ok()?;
            let at: usize = place[2].parse().ok()?;
            let near = text.lines().enumerate().skip(at.saturating_sub(4)).take(7);
            Some(near.map(|(n, line)| format!("\n    {}: {}", n + 1, clip(line, 160))).collect::<String>())
        });
        let lines = lines.or_else(|| {
            // La prueba que falla, para ver si lo que está mal es ella.
            let name = problem.strip_prefix("Prueba «").filter(|_| shown < 2)?.split('»').next()?;
            let start = tests.lines().position(|line| line.contains("test(") && line.contains(name))?;
            let body: Vec<&str> = tests.lines().skip(start).take(20).collect();
            let end = body.iter().position(|line| line.trim_end() == "});").unwrap_or(body.len() - 1);
            Some(body[..=end].iter().map(|line| format!("\n    {}", clip(line, 160))).collect())
        });
        if let Some(lines) = lines {
            problem.push_str(&lines);
            shown += 1;
        }
    }
    problems
}

/// Los nombres que escriben `unittest -v`, `node --test` y `cargo test`.
fn named_tests(output: &str) -> Vec<String> {
    static LINES: LazyLock<Regex> = LazyLock::new(|| {
        Regex::new(r"(?m)^(?:(test\w*) \([^)]*\).*\.\.\. ok|\s*(?:✔|ok \d+ -) (.+?)(?: \([\d.]+ms\))?|test (\S+) \.\.\. ok)\s*$").unwrap()
    });
    LINES.captures_iter(output).filter_map(|found| found.iter().skip(1).flatten().next().map(|name| name.as_str().to_string())).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_left_out_is_noticed() {
        for text in ["// ... resto del código", "  // TODO: guardar", "/* existing code */", "# el resto de las funciones", "<!-- aquí va la lista -->"] {
            assert!(unfinished(text).is_some(), "{text}");
        }
        for text in ["// Guarda todo", "const todo = [];", "f(...args)", "# Título", "// Todos los puntos", "a[...b]"] {
            assert!(unfinished(text).is_none(), "{text}");
        }
    }

    #[test]
    fn modules_are_refused_only_in_pages() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path();
        let code = "// Lista\nimport { leer } from './datos.js';";
        assert!(needs_modules(root, "app.js", code).is_none());
        std::fs::write(root.join("index.html"), "").unwrap();
        assert!(needs_modules(root, "app.js", code).unwrap().contains("línea 2"));
        for text in ["import './a.js'", "  export function a() {}", "const { a } = require('b')"] {
            assert!(needs_modules(root, "app.js", text).is_some(), "{text}");
        }
        for text in ["const importe = 3;", "exportar();", "// import a from 'b'", "importar('x')"] {
            assert!(needs_modules(root, "app.js", text).is_none(), "{text}");
        }
        std::fs::write(root.join("package.json"), "{}").unwrap();
        assert!(needs_modules(root, "app.js", code).is_none());
    }

    #[test]
    fn the_usual_mistakes_in_tests_are_explained() {
        let wrong = |text: &str| wrong_tests(TESTS, text).unwrap_or_default();
        assert!(wrong("// a\nasync function test(\"añade\", async () => {").contains("línea 2: sobra"));
        assert!(wrong("async function wait(ms) {").contains("«wait»") && wrong("const click = 1").contains("«click»"));
        assert!(wrong("test(\"a\", async () => {\n  const texto = text(\"#a\");\n  await wait(5);\n});\nfunction preparar() {}").is_empty());
        let folder = tempfile::tempdir().unwrap();
        let own = "const { test, click } = require(\"nova\");\nimport { test } from './nova.js'\nconst {\n  wait\n} = window;\nasync function test('a', async () => {\n  const n = count(\"li\");\n});";
        let tidied = tidy(folder.path(), TESTS, own.into());
        assert_eq!(tidied, "test('a', async () => {\n  const n = count(\"li\");\n});");
        assert_eq!(tidy(folder.path(), "app.js", own.into()), own);
        let page = "<html><p>a</p></html>\n--- app.js ---\nconst a = 1;";
        assert_eq!(tidy(folder.path(), "index.html", page.into()), "<html><p>a</p></html>\n");
        let same = "  expect(text(\"#a\")).toBe(suma(1));\n  expect(count(\"li\")).toBe(1);";
        assert_eq!(tidy(folder.path(), TESTS, same.into()), same);
        let closed = tidy(folder.path(), TESTS, "  expect(text(\"#a li\").toContain(\"pan (1)\"));".into());
        assert_eq!(closed, "  expect(text(\"#a li\")).toContain(\"pan (1)\");");
        assert!(wrong_tests("app.js", "function reload() {}").is_none());
    }

    #[test]
    fn failures_show_their_code() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("app.js"), "uno\ndos\ntres\ncuatro\ncinco\nseis\n").unwrap();
        let failed = |error: &str| vec!["Prueba «a»: Se esperaba 1, y es 0".to_string(), format!("Página: {error} (app.js, línea 5)")];
        let found = explained(folder.path(), failed("TypeError: x"));
        assert_eq!(found[1], "Página: TypeError: x (app.js, línea 5)\n    2: dos\n    3: tres\n    4: cuatro\n    5: cinco\n    6: seis");
        assert_eq!(explained(folder.path(), failed("SyntaxError: x")).len(), 1);
        std::fs::write(folder.path().join(TESTS), "test(\"b\", 1);\ntest(\"a\", async () => {\n  mal();\n});\ntest(\"c\", 2);\n").unwrap();
        let found = explained(folder.path(), failed("TypeError: x"));
        assert!(found[0].ends_with("es 0\n    test(\"a\", async () => {\n      mal();\n    });"), "{}", found[0]);
    }

    #[test]
    fn pages_must_work_alone() {
        let folder = tempfile::tempdir().unwrap();
        std::fs::write(folder.path().join("app.js"), "").unwrap();
        let html = r##"<link href="https://cdn.x/a.css"><script type="module" src="app.js"></script><img src="no.png"><a href="#x"><link href="data:,">"##;
        let found = page_problems(folder.path(), "index.html", html);
        assert_eq!(found.len(), 3, "{found:?}");
        std::fs::write(folder.path().join(BASE_STYLE), "").unwrap();
        assert!(page_problems(folder.path(), "index.html", "<p>")[0].contains("no carga ningún estilo"));
        assert!(page_problems(folder.path(), "index.html", "<link rel=\"stylesheet\" href=\"base.css\">").is_empty());
    }

    #[test]
    fn tests_are_known_by_their_name() {
        let output = "test_suma (test_a.Caso.test_suma) ... ok\ntest_mal (test_a.Caso.test_mal) ... FAIL\n✔ lee el archivo (1.2ms)\ntest a::b ... ok\n";
        assert_eq!(named_tests(output), ["test_suma", "lee el archivo", "a::b"]);
    }
}

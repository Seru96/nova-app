//! Modo automático: qué puede hacer el agente sin preguntar y dónde se detiene.
//!
//! Lo deciden reglas fijas, nunca el modelo: un correo o una web pueden
//! convencer al modelo, pero no a este archivo. Ante la duda, se pregunta.

use std::path::Path;
use std::time::Duration;

/// Sin respuesta en este tiempo, la acción no se hace y el agente sigue con lo demás.
pub const ANSWER_WAIT: Duration = Duration::from_secs(15 * 60);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Everyday {
    /// Programas conocidos que se quedan en la carpeta de trabajo.
    Contained,
    /// Compila o ejecuta el código de la carpeta de trabajo.
    RunsCode,
    /// No se reconoce.
    No,
}

const CONTAINED: &[&str] = &[
    "ls", "dir", "cat", "type", "head", "tail", "wc", "echo", "pwd", "date", "grep", "findstr", "diff", "cut", "tree",
    "stat", "file", "du", "which", "where", "mkdir", "touch", "get-childitem", "get-content", "select-string",
    "test-path", "measure-object",
];

/// Programa y órdenes suyas que se admiten.
const BUILD_TOOLS: &[(&str, &[&str])] = &[
    // Git ejecuta los programas que diga la configuración del repositorio.
    ("git", &["status", "diff", "log", "show", "add", "commit"]),
    ("cargo", &["build", "check", "test", "clippy", "fmt", "run", "doc"]),
    ("npm", &["test", "run", "ci", "start"]),
    ("pnpm", &["test", "run"]),
    ("yarn", &["test", "run"]),
    ("go", &["build", "test", "vet", "run"]),
    ("dotnet", &["build", "test", "run"]),
];

const RUNNERS: &[&str] = &["python", "python3", "py", "node", "pytest", "make", "tsc"];

/// Clasifica una orden que se va a ejecutar después de leer textos ajenos.
pub fn everyday(line: &str, workspace: &Path) -> Everyday {
    let line = line.replace("2>&1", " ");
    // Sustituciones, redirecciones y variables pueden esconder otra orden.
    if line.contains(['`', '$', '%', '^', '<', '>', '(', ')', '{', '}', '\n', '\r']) {
        return Everyday::No;
    }
    let mut verdict = Everyday::Contained;
    for part in line.replace("&&", "\n").replace("||", "\n").split(['\n', ';', '|']) {
        // Un «&» suelto deja algo corriendo por detrás.
        if part.contains('&') {
            return Everyday::No;
        }
        match judge_part(part, workspace) {
            Everyday::Contained => {}
            Everyday::RunsCode => verdict = Everyday::RunsCode,
            Everyday::No => return Everyday::No,
        }
    }
    verdict
}

fn judge_part(part: &str, workspace: &Path) -> Everyday {
    let words = words(part);
    let Some((program, args)) = words.split_first() else { return Everyday::No };
    let program = program.to_ascii_lowercase();
    let program = program.strip_suffix(".exe").unwrap_or(&program);
    if args.iter().any(|arg| leaves(arg, workspace)) {
        return Everyday::No;
    }
    if CONTAINED.contains(&program) {
        return Everyday::Contained;
    }
    // Opciones como `--config` o `VARIABLE=` permiten colar otro programa.
    let plain = args.iter().all(|arg| {
        !arg.contains(['=', '@']) && !["-exec", "--exec", "--config", "-toolexec"].contains(&arg.as_str())
    });
    let first = args.first().map(String::as_str);
    let known = match BUILD_TOOLS.iter().find(|(name, _)| *name == program) {
        Some((_, orders)) => first.is_some_and(|order| orders.contains(&order)),
        // Las pruebas y la revisión de Python y de Node.
        None if first == Some("-m") && program.starts_with("py") => {
            args.get(1).is_some_and(|module| ["unittest", "pytest", "py_compile", "compileall"].contains(&module.as_str()))
        }
        None if program == "node" && first.is_some_and(|option| ["--test", "--check"].contains(&option)) => true,
        // `python -c` y `node -e` llevan el código dentro de la propia orden.
        None if ["pytest", "make", "tsc"].contains(&program) => true,
        None => RUNNERS.contains(&program) && first.is_some_and(|file| !file.starts_with('-')),
    };
    if known && plain {
        Everyday::RunsCode
    } else {
        Everyday::No
    }
}

fn words(part: &str) -> Vec<String> {
    part.split_whitespace().map(|word| word.replace(['"', '\''], "")).filter(|word| !word.is_empty()).collect()
}

/// `true` si el argumento puede apuntar fuera de la carpeta de trabajo.
fn leaves(arg: &str, workspace: &Path) -> bool {
    if arg.contains("://") {
        return true;
    }
    if arg.starts_with('-') && !arg.contains('=') {
        return arg.contains(['/', '\\']);
    }
    let value = arg.rsplit('=').next().unwrap_or(arg);
    if value.split(['/', '\\']).any(|piece| piece == "..") {
        return true;
    }
    let rooted = value.starts_with(['/', '\\', '~']) || value.as_bytes().get(1) == Some(&b':');
    rooted && !Path::new(value).starts_with(workspace)
}

/// Motivo para detenerse aunque no se haya leído nada ajeno. Complementa a la
/// lista de comandos peligrosos, que pregunta siempre.
pub fn stop_reason(line: &str, workspace: &Path) -> Option<&'static str> {
    const WRITERS: &[&str] = &[
        "mv", "cp", "ln", "tee", "sed", "truncate", "install", "move", "copy", "ren", "xcopy", "robocopy", "mklink",
        "move-item", "copy-item", "rename-item", "set-content", "add-content", "out-file", "new-item", "tar", "unzip",
        "expand-archive",
    ];
    const INSTALLERS: &[&str] = &["install", "i", "add", "global"];
    let spaced = line.replace("2>&1", " ").replace(">>", ">").replace('>', " > ");
    for part in spaced.split(['\n', ';', '|', '&']) {
        let words = words(part);
        let Some((program, args)) = words.split_first() else { continue };
        let program = program.to_ascii_lowercase();
        let program = program.strip_suffix(".exe").unwrap_or(&program);
        let outside = |arg: &String| arg != "/dev/null" && (arg.starts_with('$') || leaves(arg, workspace));
        let redirected = words.iter().zip(words.iter().skip(1)).any(|(sign, target)| sign == ">" && outside(target));
        if redirected || WRITERS.contains(&program) && args.iter().any(outside) {
            return Some("Puede cambiar archivos fuera de la carpeta de trabajo.");
        }
        let mut orders = args.iter().filter(|arg| !arg.starts_with('-'));
        let installs = orders.next().is_some_and(|order| INSTALLERS.contains(&order.as_str()));
        let installer = match program {
            // Sin nombre de paquete solo instala lo que ya pide el proyecto.
            "npm" | "pnpm" | "yarn" | "bun" => installs && orders.next().is_some(),
            "pip" | "pip3" | "pipx" | "uv" | "gem" | "cargo" | "go" | "dotnet" => installs,
            "python" | "python3" | "py" => args.windows(3).any(|three| three == ["-m", "pip", "install"]),
            "npx" | "msiexec" | "installer" => true,
            _ => program.ends_with(".msi"),
        };
        if installer {
            return Some("Instala o descarga programas.");
        }
    }
    None
}

/// `true` si la orden trae contenido de internet.
pub fn reaches_internet(line: &str) -> bool {
    let line = line.to_ascii_lowercase();
    line.contains("://")
        || line
            .split(|c: char| !c.is_ascii_alphanumeric() && c != '-')
            .any(|word| ["curl", "wget", "iwr", "irm", "invoke-webrequest", "invoke-restmethod"].contains(&word))
}

/// `true` si la orden nombra algo de fuera de la carpeta de trabajo.
pub fn looks_outside(line: &str, workspace: &Path) -> bool {
    line.contains(['$', '%']) || words(line).iter().any(|word| leaves(word, workspace))
}

/// Un documento nuevo en una carpeta normal del usuario. Nunca un programa, ni
/// un archivo oculto, ni nada que ya exista.
pub fn may_create(path: &Path, home: &Path) -> bool {
    const DOCUMENTS: &[&str] = &["txt", "md", "csv", "tsv", "json", "log", "tex", "srt", "docx", "xlsx", "pdf"];
    let Ok(inside) = path.strip_prefix(home) else { return false };
    let visible = inside.components().all(|part| {
        let name = part.as_os_str().to_string_lossy().to_lowercase();
        !name.starts_with('.') && !["appdata", "library"].contains(&name.as_str())
    });
    let document = path
        .extension()
        .is_some_and(|extension| DOCUMENTS.contains(&extension.to_string_lossy().to_lowercase().as_str()));
    // `symlink_metadata` ve también los enlaces rotos.
    visible && document && inside.components().count() > 1 && path.symlink_metadata().is_err()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn judge(line: &str) -> Everyday {
        everyday(line, Path::new("/trabajo"))
    }

    #[test]
    fn everyday_commands_are_recognised() {
        for line in ["ls -la src", "mkdir -p a/b && touch a/b/c.txt", "cat notas.txt | grep -n hola", "cat /trabajo/x"] {
            assert_eq!(judge(line), Everyday::Contained, "{line}");
        }
        for line in ["cargo test foo::bar 2>&1 | tail -5", "npm run build:web", "python informe.py", "git status", "pytest", "python3 -m unittest -v", "node --test"] {
            assert_eq!(judge(line), Everyday::RunsCode, "{line}");
        }
    }

    #[test]
    fn anything_unusual_is_not_everyday() {
        for line in [
            "", "programa-raro", "echo $(whoami)", "echo x > a.sh", "cat ../secreto", "cat ~/notas", "cat /etc/passwd",
            "cat /trabajo/../etc/passwd", "python -c 'import os'", "node -e 1", "bash x.sh", "./x", "git clone x",
            "git -c core.pager=x log", "cargo test --config x", "make SHELL=x", "go test -exec x", "ls & otro",
            "curl https://x.com", "grep --file=/etc/passwd x", "go run x@latest", "echo %USERPROFILE%", "python3 -m http.server", "python3 -m", "ls\nbash x",
            "cat 'C:\\Users\\a'", "tail -f/etc/passwd",
        ] {
            assert_eq!(judge(line), Everyday::No, "{line}");
        }
    }

    #[test]
    fn installing_and_writing_outside_stop_the_agent() {
        let stops = |line: &str| stop_reason(line, Path::new("/trabajo")).is_some();
        for line in [
            "mv a.txt ~/Documentos/", "cp a /otro/b", "echo x > /otro/b", "echo x >> ~/.bashrc", "echo x >$HOME/.profile",
            "cd x && cp a ../b", "npm install left-pad", "npm i -g x", "pip install x", "python -m pip install x",
            "cargo install x", "npx x", "msiexec /i x.msi",
        ] {
            assert!(stops(line), "{line}");
        }
        for line in ["cp a b", "echo x > a.txt", "npm install", "npm ci", "cargo test > /dev/null 2>&1", "mv a /trabajo/b"] {
            assert!(!stops(line), "{line}");
        }
    }

    #[test]
    fn what_a_command_brings_in_is_noticed() {
        assert!(reaches_internet("curl example.com") && reaches_internet("git clone https://x.com/a"));
        assert!(!reaches_internet("cargo test"));
        assert!(looks_outside("cat ~/notas", Path::new("/trabajo")));
        assert!(!looks_outside("cat notas", Path::new("/trabajo")));
    }

    #[test]
    fn only_new_plain_documents_are_created_outside() {
        let home = tempfile::tempdir().unwrap();
        let may = |path: &str| may_create(&home.path().join(path), home.path());
        assert!(may("Documentos/resumen.md") && may("Documentos/carta.docx") && may("Documentos/gastos.xlsx"));
        for path in [".config/x.json", "Library/x.txt", "AppData/x.txt", "Documentos/x.sh", "Documentos/x", "suelto.md"] {
            assert!(!may(path), "{path}");
        }
        std::fs::create_dir(home.path().join("Documentos")).unwrap();
        std::fs::write(home.path().join("Documentos/resumen.md"), "").unwrap();
        assert!(!may("Documentos/resumen.md"), "ya existe");
        assert!(!may_create(Path::new("/etc/x.txt"), home.path()));
    }
}

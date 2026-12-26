//! Abrir aplicaciones, páginas y documentos como si lo hiciera el usuario.
//!
//! No pasa por el intérprete de comandos: el nombre y el destino van como
//! argumentos sueltos, así que un texto raro no puede convertirse en una orden.

use crate::shell;
use anyhow::{bail, Context, Result};
use async_trait::async_trait;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::time::Duration;
use url::Url;

const LAUNCH_WAIT: Duration = Duration::from_secs(25);

#[derive(Debug, Clone, PartialEq)]
pub enum Target {
    Page(Url),
    File(PathBuf),
}

/// Con aplicación, con destino o con los dos. Sin aplicación, la habitual.
#[derive(Debug, Clone, PartialEq)]
pub struct Launch {
    pub app: Option<String>,
    pub target: Option<Target>,
}

#[async_trait]
pub trait Launcher: Send + Sync {
    async fn launch(&self, launch: &Launch) -> Result<()>;
}

pub struct SystemLauncher;

#[async_trait]
impl Launcher for SystemLauncher {
    async fn launch(&self, launch: &Launch) -> Result<()> {
        let target = launch.target.as_ref().map(|target| match target {
            Target::Page(url) => url.to_string(),
            Target::File(path) => path.display().to_string(),
        });
        if cfg!(target_os = "macos") {
            launch_mac(launch.app.as_deref(), target.as_deref()).await
        } else if cfg!(windows) {
            launch_windows(launch.app.as_deref(), target.as_deref()).await
        } else {
            launch_linux(launch.app.as_deref(), target.as_deref())
        }
    }
}

/// Nombre de aplicación admisible: nunca una ruta ni una opción.
pub fn app_name(name: &str) -> Result<String> {
    let name = name.trim().trim_end_matches(".app").trim();
    if name.is_empty()
        || name.chars().count() > 80
        || name.starts_with('-')
        || name.contains(['/', '\\', '"', '*', '?', '[', ']', '`'])
        || name.chars().any(char::is_control)
    {
        bail!("«app» debe ser el nombre de una aplicación instalada, por ejemplo Safari. Para un archivo usa «path».");
    }
    Ok(name.into())
}

/// `open` solo conoce las aplicaciones de Apple por su nombre en inglés.
pub(crate) fn mac_name(name: &str) -> &str {
    const NAMES: &[(&str, &str)] = &[
        ("notas", "Notes"),
        ("calculadora", "Calculator"),
        ("calendario", "Calendar"),
        ("correo", "Mail"),
        ("mensajes", "Messages"),
        ("fotos", "Photos"),
        ("música", "Music"),
        ("mapas", "Maps"),
        ("recordatorios", "Reminders"),
        ("contactos", "Contacts"),
        ("vista previa", "Preview"),
        ("editor de texto", "TextEdit"),
        ("ajustes", "System Settings"),
        ("ajustes del sistema", "System Settings"),
        ("monitor de actividad", "Activity Monitor"),
        ("chrome", "Google Chrome"),
        ("edge", "Microsoft Edge"),
        ("word", "Microsoft Word"),
        ("excel", "Microsoft Excel"),
        ("powerpoint", "Microsoft PowerPoint"),
    ];
    let lower = name.to_lowercase();
    NAMES.iter().find(|(known, _)| *known == lower).map_or(name, |(_, real)| real)
}

fn mac_arguments(app: Option<&str>, target: Option<&str>) -> Vec<String> {
    let mut arguments = Vec::new();
    if let Some(app) = app {
        arguments.extend(["-a".to_string(), mac_name(app).to_string()]);
    }
    arguments.extend(target.map(str::to_string));
    arguments
}

async fn launch_mac(app: Option<&str>, target: Option<&str>) -> Result<()> {
    let mut command = shell::command(Path::new("/usr/bin/open"));
    command.args(mac_arguments(app, target));
    finish(command, app).await
}

/// El nombre y el destino llegan por el entorno: PowerShell no los interpreta.
const WINDOWS_SCRIPT: &str = r#"
[Console]::OutputEncoding = [Text.Encoding]::UTF8
$ErrorActionPreference = 'Stop'
$app = $env:NOVA_APP
$target = $env:NOVA_TARGET
if (-not $app) { Start-Process -FilePath $target; exit 0 }
$all = @(Get-StartApps | Where-Object { $_.Name -notmatch 'uninstall|desinstalar' })
$found = @($all | Where-Object { $_.Name -eq $app })
if (-not $found) { $found = @($all | Where-Object { $_.Name -like ('*' + $app + '*') } | Sort-Object { $_.Name.Length }) }
if (-not $found) { [Console]::Error.WriteLine('No aparece en el menú Inicio.'); exit 1 }
if (-not $target) { Start-Process -FilePath ('shell:AppsFolder\' + $found[0].AppID); exit 0 }
# Por AppsFolder se pierde el destino: hace falta el programa de verdad.
$name = $found[0].Name
$exe = $null
$menus = @([Environment]::GetFolderPath('CommonPrograms'), [Environment]::GetFolderPath('Programs'))
$link = Get-ChildItem -LiteralPath $menus -Recurse -Filter '*.lnk' -ErrorAction SilentlyContinue |
    Where-Object { $_.BaseName -eq $name } | Select-Object -First 1
if ($link) { $exe = (New-Object -ComObject WScript.Shell).CreateShortcut($link.FullName).TargetPath }
if (-not $exe -or $exe -notlike '*.exe') {
    $command = Get-Command ($app + '.exe') -CommandType Application -ErrorAction SilentlyContinue | Select-Object -First 1
    $exe = if ($command) { $command.Source } else { $null }
}
if (-not $exe) { [Console]::Error.WriteLine('Esa aplicación no admite que se le indique qué abrir.'); exit 1 }
$quote = [string][char]34
Start-Process -FilePath $exe -ArgumentList ($quote + $target + $quote)
"#;

async fn launch_windows(app: Option<&str>, target: Option<&str>) -> Result<()> {
    if target.is_some_and(|target| target.contains('"')) {
        bail!("La dirección o la ruta contiene comillas y no se puede abrir.");
    }
    let mut command = shell::command(Path::new("powershell.exe"));
    command
        .args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", WINDOWS_SCRIPT])
        .env("NOVA_APP", app.unwrap_or_default())
        .env("NOVA_TARGET", target.unwrap_or_default());
    finish(command, app).await
}

/// Nova no se distribuye para Linux, pero ahí se desarrolla y se prueba.
fn launch_linux(app: Option<&str>, target: Option<&str>) -> Result<()> {
    let program = shell::find_program(&app.unwrap_or("xdg-open").to_lowercase())?;
    let mut child = shell::command(&program)
        .kill_on_drop(false)
        .args(target)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .with_context(|| format!("no se pudo abrir {}", program.display()))?;
    tokio::spawn(async move { child.wait().await });
    Ok(())
}

async fn finish(mut command: tokio::process::Command, app: Option<&str>) -> Result<()> {
    let output = tokio::time::timeout(LAUNCH_WAIT, command.stdin(Stdio::null()).output())
        .await
        .context("El sistema no ha respondido al intentar abrirlo.")?
        .context("no se pudo pedir al sistema que lo abriera")?;
    if output.status.success() {
        return Ok(());
    }
    let detail = String::from_utf8_lossy(&output.stderr);
    match app {
        Some(app) => bail!(
            "No se ha podido abrir «{app}»: {}. Comprueba el nombre o quita «app» para usar el programa habitual.",
            detail.trim().trim_end_matches('.')
        ),
        None => bail!("No se ha podido abrir: {}", detail.trim()),
    }
}

/// Documentos que solo se muestran. Lo demás podría ejecutar algo al abrirse.
pub fn only_shows(path: &Path) -> bool {
    const DOCUMENTS: &[&str] = &[
        "txt", "md", "csv", "tsv", "json", "log", "pdf", "docx", "xlsx", "pptx", "odt", "ods", "pages", "numbers",
        "png", "jpg", "jpeg", "gif", "webp", "heic", "bmp", "tiff", "mp3", "m4a", "wav", "mp4", "mov", "epub",
    ];
    match path.extension() {
        // Una carpeta con extensión puede ser una aplicación de macOS.
        None => path.is_dir(),
        Some(extension) => DOCUMENTS.contains(&extension.to_string_lossy().to_lowercase().as_str()),
    }
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use std::sync::Mutex;

    #[derive(Default)]
    pub struct FakeLauncher {
        pub log: Mutex<Vec<Launch>>,
    }

    #[async_trait]
    impl Launcher for FakeLauncher {
        async fn launch(&self, launch: &Launch) -> Result<()> {
            self.log.lock().unwrap().push(launch.clone());
            Ok(())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_app_is_a_name_and_nothing_else() {
        assert_eq!(app_name(" Safari.app ").unwrap(), "Safari");
        assert_eq!(app_name("Visual Studio Code").unwrap(), "Visual Studio Code");
        for name in ["", "-n", "/tmp/x.app", "..\\x", "a\nb", "*", "\"x"] {
            assert!(app_name(name).is_err(), "{name}");
        }
    }

    #[test]
    fn mac_apps_are_opened_by_their_real_name() {
        assert_eq!(mac_arguments(Some("Notas"), None), ["-a", "Notes"]);
        assert_eq!(mac_arguments(Some("Safari"), Some("https://x.com/")), ["-a", "Safari", "https://x.com/"]);
        assert_eq!(mac_arguments(None, Some("https://x.com/")), ["https://x.com/"]);
    }

    #[test]
    fn programs_are_not_documents() {
        let folder = tempfile::tempdir().unwrap();
        let bundle = folder.path().join("Juego.app");
        std::fs::create_dir(&bundle).unwrap();
        let plain = folder.path().join("fotos");
        std::fs::create_dir(&plain).unwrap();
        assert!(only_shows(&plain) && only_shows(Path::new("/a/informe.PDF")));
        for path in [bundle.as_path(), Path::new("/a/x.command"), Path::new("/a/x"), Path::new("/a/x.html")] {
            assert!(!only_shows(path), "{}", path.display());
        }
    }
}

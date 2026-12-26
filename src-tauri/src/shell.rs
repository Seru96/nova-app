//! Ejecución de procesos: con límite de tiempo, cancelables y sin dejar hijos
//! sueltos.

use anyhow::{bail, Context, Result};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::OnceLock;
use std::time::Duration;
use tokio::io::{AsyncRead, AsyncReadExt};
use tokio::process::{Child, Command};
use tokio_util::sync::CancellationToken;

/// De la salida se guarda el principio y el final: ahí suele estar el error.
const KEEP_HEAD: usize = 12_000;
const KEEP_TAIL: usize = 12_000;

#[derive(Debug)]
pub struct Output {
    pub code: Option<i32>,
    pub text: String,
}

/// PATH del usuario. Una app de macOS abierta desde el Finder no hereda el de
/// la terminal, así que hay que preguntárselo a su intérprete.
fn user_path() -> OsString {
    static PATH: OnceLock<OsString> = OnceLock::new();
    PATH.get_or_init(|| {
        let inherited = std::env::var_os("PATH").unwrap_or_default();
        #[cfg(target_os = "macos")]
        {
            let shell = std::env::var_os("SHELL").unwrap_or_else(|| "/bin/zsh".into());
            let asked = std::process::Command::new(shell)
                .args(["-lc", "printf %s \"$PATH\""])
                .stdin(Stdio::null())
                .stderr(Stdio::null())
                .output();
            if let Ok(output) = asked {
                let path = String::from_utf8_lossy(&output.stdout).trim().to_string();
                if output.status.success() && !path.is_empty() {
                    return path.into();
                }
            }
        }
        inherited
    })
    .clone()
}

/// Localiza un programa. En Windows prueba también `.cmd` y `.bat`, que es
/// como se instalan `npx` y compañía.
pub fn find_program(name: &str) -> Result<PathBuf> {
    let direct = Path::new(name);
    if direct.components().count() > 1 {
        return if direct.is_file() { Ok(direct.into()) } else { bail!("no existe {name}") };
    }
    let extensions: &[&str] = if cfg!(windows) { &[".exe", ".cmd", ".bat", ""] } else { &[""] };
    std::env::split_paths(&user_path())
        .flat_map(|folder| extensions.iter().map(move |ext| folder.join(format!("{name}{ext}"))))
        .find(|candidate| candidate.is_file())
        .with_context(|| format!("no encuentro el programa «{name}» en este equipo"))
}

/// Prepara un proceso en su propio grupo, sin ventana y con el PATH bueno.
pub fn command(program: &Path) -> Command {
    let mut command = Command::new(program);
    command.env("PATH", user_path()).kill_on_drop(true);
    #[cfg(unix)]
    command.process_group(0);
    #[cfg(windows)]
    command.creation_flags(0x0800_0000); // CREATE_NO_WINDOW
    command
}

/// Mata el proceso y a sus hijos.
pub async fn kill_tree(child: &mut Child) {
    if let Some(id) = child.id() {
        #[cfg(unix)]
        // SEGURIDAD: el grupo lo ha creado `command` y el proceso sigue sin
        // recoger, así que el identificador es suyo.
        unsafe {
            libc::kill(-(id as i32), libc::SIGKILL);
        }
        #[cfg(windows)]
        {
            let killed = command(Path::new("taskkill"))
                .args(["/PID", &id.to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status()
                .await;
            if let Err(error) = killed {
                tracing::warn!(%error, "no se pudo usar taskkill");
            }
        }
    }
    if let Err(error) = child.kill().await {
        tracing::debug!(%error, "el proceso ya había terminado");
    }
}

fn shell_command(line: &str) -> Command {
    #[cfg(windows)]
    {
        let mut shell = command(Path::new("powershell.exe"));
        let line = format!("[Console]::OutputEncoding=[Text.Encoding]::UTF8; {line}");
        shell.args(["-NoLogo", "-NoProfile", "-NonInteractive", "-Command", &line]);
        shell
    }
    #[cfg(not(windows))]
    {
        let shell = if cfg!(target_os = "macos") { "/bin/zsh" } else { "/bin/sh" };
        let mut shell = command(Path::new(shell));
        shell.args(["-c", line]);
        shell
    }
}

/// Lee hasta el final sin guardar más de lo necesario en memoria.
async fn collect(mut stream: impl AsyncRead + Unpin) -> String {
    let (mut head, mut tail, mut skipped) = (Vec::new(), Vec::new(), 0);
    let mut chunk = [0_u8; 8192];
    while let Ok(read) = stream.read(&mut chunk).await {
        if read == 0 {
            break;
        }
        let mut data = &chunk[..read];
        if head.len() < KEEP_HEAD {
            let take = data.len().min(KEEP_HEAD - head.len());
            head.extend_from_slice(&data[..take]);
            data = &data[take..];
        }
        tail.extend_from_slice(data);
        if tail.len() > KEEP_TAIL * 2 {
            let extra = tail.len() - KEEP_TAIL;
            tail.drain(..extra);
            skipped += extra;
        }
    }
    let mut text = String::from_utf8_lossy(&head).into_owned();
    if skipped > 0 {
        text.push_str(&format!("\n… {skipped} bytes omitidos …\n"));
    }
    text.push_str(&String::from_utf8_lossy(&tail));
    text
}

pub async fn run(line: &str, folder: &Path, timeout: Duration, cancel: &CancellationToken) -> Result<Output> {
    finish(shell_command(line), folder, timeout, cancel).await
}

/// Un programa con sus argumentos, sin intérprete de por medio.
pub async fn output(program: &Path, args: &[String], folder: &Path, timeout: Duration, cancel: &CancellationToken) -> Result<Output> {
    let mut command = command(program);
    command.args(args);
    finish(command, folder, timeout, cancel).await
}

async fn finish(mut command: Command, folder: &Path, timeout: Duration, cancel: &CancellationToken) -> Result<Output> {
    let mut child = command
        .current_dir(folder)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("no se pudo arrancar el programa")?;
    let stdout = child.stdout.take().context("sin salida del proceso")?;
    let stderr = child.stderr.take().context("sin salida de errores del proceso")?;

    let finished = tokio::select! {
        done = async { tokio::join!(collect(stdout), collect(stderr), child.wait()) } => Some(done),
        _ = tokio::time::sleep(timeout) => None,
        _ = cancel.cancelled() => {
            kill_tree(&mut child).await;
            bail!(crate::model_engine::CANCELLED);
        }
    };
    let Some((stdout, stderr, status)) = finished else {
        kill_tree(&mut child).await;
        bail!("El comando no ha terminado en {} s y se ha parado.", timeout.as_secs());
    };
    let mut text = stdout.trim_end().to_string();
    if !stderr.trim().is_empty() {
        if !text.is_empty() {
            text.push('\n');
        }
        text.push_str("[stderr]\n");
        text.push_str(stderr.trim_end());
    }
    Ok(Output { code: status?.code(), text })
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[tokio::test]
    async fn output_and_exit_code_are_returned() {
        let cancel = CancellationToken::new();
        let output =
            run("echo hola; echo mal >&2; exit 3", Path::new("/"), Duration::from_secs(5), &cancel).await.unwrap();
        assert_eq!((output.code, output.text.as_str()), (Some(3), "hola\n[stderr]\nmal"));
        let long = run("yes | head -c 400000", Path::new("/"), Duration::from_secs(5), &cancel).await.unwrap();
        assert!(long.text.contains("omitidos") && long.text.len() < 60_000);
    }

    #[tokio::test]
    async fn a_timeout_also_kills_the_children() {
        let folder = tempfile::tempdir().unwrap();
        let line = "(sleep 1; touch vivo) & wait";
        let result = run(line, folder.path(), Duration::from_millis(200), &CancellationToken::new()).await;
        assert!(result.is_err());
        tokio::time::sleep(Duration::from_millis(1300)).await;
        assert!(!folder.path().join("vivo").exists());
    }

    #[test]
    fn programs_are_found_in_the_path() {
        assert!(find_program("sh").unwrap().is_file());
        assert!(find_program("no-existe-de-verdad").is_err());
    }
}

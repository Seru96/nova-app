//! Documentos de Word, Excel y PDF que escribe el agente.

use super::{clip, is_sensitive, read_text, ToolContext};
use crate::agent_loop::text_arg;
use crate::documents;
use crate::office::{book, compose, sheet, word, Format};
use crate::protocol::{new_id, Artifact, ArtifactKind};
use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Lo que se guarda y lo que se enseña de un documento.
struct Written {
    bytes: Vec<u8>,
    preview: String,
    notes: Vec<String>,
}

/// Un documento muy largo se ve recortado; el archivo está entero.
const MAX_PREVIEW_CHARS: usize = 200_000;

fn given<'a>(args: &'a Value, name: &str) -> Option<&'a str> {
    args[name].as_str().filter(|text| !text.trim().is_empty())
}

/// Añade la extensión que falta y comprueba la que hay.
fn with_format(path: &str, usual: &str, allowed: &[Format]) -> Result<(String, Format)> {
    let path = path.trim();
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    let extension = name.rsplit_once('.').map(|(_, extension)| extension.to_lowercase());
    match extension.as_deref() {
        // «Informe v1.2» no tiene extensión: lo que sigue al punto es un número.
        Some(extension) if extension.chars().any(char::is_alphabetic) && extension.len() <= 5 && !extension.contains(' ') => {
            match Format::parse(extension).filter(|format| allowed.contains(format)) {
                Some(format) => Ok((path.into(), format)),
                None => bail!(
                    "Esta herramienta no escribe archivos «.{extension}». Word (.docx) y PDF (.pdf) se crean con \
                     create_document, Excel (.xlsx) con create_spreadsheet y el texto con write_file."
                ),
            }
        }
        _ => {
            let format = Format::parse(usual).context("formato desconocido")?;
            Ok((format!("{path}.{usual}"), format))
        }
    }
}

/// Los modelos escriben los cambios sueltos o en una lista: valen las dos.
fn changes(args: &Value) -> Result<Vec<compose::Change>> {
    let one = std::slice::from_ref(args);
    let list = args["changes"].as_array().map_or(one, Vec::as_slice);
    let mut changes = Vec::new();
    for item in list {
        let before = changes.len();
        if let Some(old) = given(item, "old") {
            let new = item["new"].as_str().context("falta «new», el texto que sustituye a «old»")?;
            let all = item["all"].as_bool().unwrap_or(false);
            changes.push(compose::Change::Replace { old: old.into(), new: new.into(), all });
        }
        if let Some(after) = given(item, "after") {
            let content = given(item, "content").context("falta «content», lo que se añade detrás de «after»")?;
            changes.push(compose::Change::InsertAfter { after: after.into(), content: content.into() });
        }
        if let Some(content) = given(item, "append") {
            changes.push(compose::Change::Append { content: content.into() });
        }
        if changes.len() == before {
            bail!(
                "Falta el cambio. Usa «old» y «new» para cambiar un texto, «after» y «content» para añadir detrás de un \
                 texto, o «append» para añadir al final. Para escribirlo entero de nuevo usa create_document."
            );
        }
    }
    Ok(changes)
}

/// Un documento raro puede hacer fallar una biblioteca: aquí no pasa nada.
async fn work<T: Send + 'static>(task: impl FnOnce() -> Result<T> + Send + 'static) -> Result<T> {
    match tokio::task::spawn_blocking(task).await {
        Ok(done) => done,
        Err(_) => bail!("No se ha podido preparar el documento: tiene algo que Nova no sabe tratar."),
    }
}

fn shown_sheets(bytes: &[u8]) -> String {
    sheet::load(bytes).map(|sheets| sheet::grid(&sheets).to_string()).unwrap_or_default()
}

/// Se escribe aparte y se cambia al final, para no dejar nunca uno a medias.
async fn replace_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().context("la ruta no tiene carpeta")?;
    tokio::fs::create_dir_all(folder).await.with_context(|| format!("no se pudo crear {}", folder.display()))?;
    let part = folder.join(format!(".nova-{}.tmp", new_id()));
    let written = async {
        tokio::fs::write(&part, bytes).await?;
        if let Ok(data) = tokio::fs::metadata(path).await {
            tokio::fs::set_permissions(&part, data.permissions()).await?;
        }
        tokio::fs::rename(&part, path).await
    }
    .await;
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&part).await;
        // Word y Excel bloquean en Windows lo que tienen abierto.
        if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
            bail!("{} está abierto en otro programa o protegido. Pide al usuario que lo cierre.", path.display());
        }
        return Err(error).with_context(|| format!("no se pudo escribir {}", path.display()));
    }
    Ok(())
}

impl ToolContext<'_> {
    pub(super) async fn create_document(&self, args: &Value) -> Result<String> {
        let (path, format) = with_format(&text_arg(args, "path")?, "docx", &[Format::Word, Format::Pdf])?;
        let mut notes = Vec::new();
        let content = match (given(args, "content"), given(args, "from")) {
            (Some(content), _) => content.to_string(),
            (None, Some(from)) => {
                let source = self.readable(&serde_json::json!({ "path": from })).await?;
                match documents::read(&source).await {
                    Some(text) => {
                        self.taint();
                        notes.push("Se han pasado el texto y las tablas, no las imágenes ni el diseño del original.".into());
                        text.with_context(|| format!("no se pudo leer {}", source.display()))?
                    }
                    None => read_text(&source).await?,
                }
            }
            (None, None) => bail!("falta el argumento «content» con el texto en Markdown"),
        };
        let landscape = args["landscape"].as_bool().unwrap_or(false);
        let title = given(args, "title").map_or_else(|| stem(&path), str::to_string);
        let written = work(move || {
            let made = format.render(&content, &title, landscape)?;
            notes.extend(made.notes);
            Ok(Written { bytes: made.bytes, preview: content, notes })
        })
        .await?;
        self.deliver(&path, None, format, written).await
    }

    pub(super) async fn edit_document(&self, args: &Value) -> Result<String> {
        let (path, format) = with_format(&text_arg(args, "path")?, "docx", &[Format::Word, Format::Pdf])?;
        if format == Format::Pdf {
            bail!(
                "Un PDF no se puede modificar. Léelo con read_file y crea otro con create_document, o cambia el Word del \
                 que salió."
            );
        }
        let changes = changes(args)?;
        let before = self.existing(&path).await?;
        let bytes = before.clone();
        let written = work(move || {
            let bytes = compose::edit(&bytes, &changes)?;
            let preview = word::read(&bytes).unwrap_or_default();
            Ok(Written { bytes, preview, notes: Vec::new() })
        })
        .await?;
        self.deliver(&path, Some(before), format, written).await
    }

    pub(super) async fn create_spreadsheet(&self, args: &Value) -> Result<String> {
        let (path, format) = with_format(&text_arg(args, "path")?, "xlsx", &[Format::Sheet])?;
        if path.to_lowercase().ends_with(".xlsm") {
            bail!("Nova no crea macros. Usa la extensión .xlsx.");
        }
        let args = args.clone();
        let written = work(move || {
            let made = book::create(&args)?;
            Ok(Written { preview: shown_sheets(&made.bytes), bytes: made.bytes, notes: made.notes })
        })
        .await?;
        self.deliver(&path, None, format, written).await
    }

    pub(super) async fn edit_spreadsheet(&self, args: &Value) -> Result<String> {
        let (path, format) = with_format(&text_arg(args, "path")?, "xlsx", &[Format::Sheet])?;
        let before = self.existing(&path).await?;
        let (bytes, args) = (before.clone(), args.clone());
        let written = work(move || {
            let made = book::edit(&bytes, &args)?;
            Ok(Written { preview: shown_sheets(&made.bytes), bytes: made.bytes, notes: made.notes })
        })
        .await?;
        self.deliver(&path, Some(before), format, written).await
    }

    async fn existing(&self, path: &str) -> Result<Vec<u8>> {
        let path = self.readable(&serde_json::json!({ "path": path })).await?;
        let data = tokio::fs::metadata(&path).await.with_context(|| format!("no existe {}", path.display()))?;
        if data.len() > documents::MAX_DOCUMENT_BYTES {
            bail!("El documento es demasiado grande.");
        }
        let bytes = tokio::fs::read(&path).await.with_context(|| format!("no se pudo abrir {}", path.display()))?;
        if !self.brain.store.wrote_file(&path, &bytes)? {
            // Los avisos sobre un documento ajeno pueden citar su texto.
            self.taint();
        }
        Ok(bytes)
    }

    /// Guarda el documento, con permiso si no es de Nova, y lo enseña.
    async fn deliver(&self, path: &str, before: Option<Vec<u8>>, format: Format, written: Written) -> Result<String> {
        let edited = before.is_some();
        let target = self.resolve(path)?;
        if target.is_dir() {
            bail!("{} es una carpeta.", target.display());
        }
        let before = match before {
            Some(before) => Some(before),
            None if target.exists() => Some(tokio::fs::read(&target).await?),
            None => None,
        };
        let summary = match format {
            Format::Sheet => written.notes.join("\n"),
            _ => clip(&written.preview, 1_500),
        };
        self.may_write(path, &target, before.as_deref(), edited, &summary).await?;
        // La respuesta puede tardar horas: entretanto pudo cambiarlo el usuario.
        if tokio::fs::read(&target).await.ok() != before {
            bail!("{} ha cambiado mientras tanto y no se ha tocado. Vuelve a leerlo y repite el cambio.", target.display());
        }
        replace_file(&target, &written.bytes).await?;

        let title = target.file_name().unwrap_or_default().to_string_lossy().into_owned();
        let kind = match format {
            Format::Word => ArtifactKind::Word,
            Format::Pdf => ArtifactKind::Pdf,
            Format::Sheet => ArtifactKind::Sheet,
        };
        let preview = match format {
            Format::Sheet => written.preview,
            _ => written.preview.chars().take(MAX_PREVIEW_CHARS).collect(),
        };
        let artifact = Artifact {
            // El mismo archivo en la misma conversación es una versión nueva.
            id: self.brain.store.file_artifact(self.conversation_id, &target)?.unwrap_or_else(new_id),
            conversation_id: self.conversation_id.into(),
            title,
            kind,
            language: None,
            preview: None,
            path: Some(target.to_string_lossy().into_owned()),
            image_sources: Vec::new(),
            from_photo: false,
            external: false,
            created_in: None,
            content: preview,
            updated_at: Utc::now(),
        };
        self.show(artifact, Some((&target, &written.bytes)))?;
        let mut lines = vec![format!(
            "{} {}. El usuario ya lo ve en el chat y desde ahí puede abrirlo o descargarlo, también en el móvil: no repitas \
             el contenido.",
            if edited { "Cambiado" } else { "Guardado" },
            target.display()
        )];
        lines.extend(written.notes);
        Ok(lines.join("\n"))
    }

    async fn may_write(&self, path: &str, target: &Path, before: Option<&[u8]>, edited: bool, summary: &str) -> Result<()> {
        let Some(before) = before else { return self.writable(path, summary).await.map(|_| ()) };
        if self.exposed() {
            self.state.mixed.store(true, Ordering::SeqCst);
        }
        let guarded = is_sensitive(target) || self.is_own_data(target);
        // Lo que Nova escribió y nadie ha cambiado después se puede rehacer.
        let ours = self.brain.store.wrote_file(target, before)? && !self.toolbox.asks_first(target);
        let shared = self.toolbox.may_change(target) && !target.is_symlink() && !self.tainted();
        if !guarded && (ours || shared) {
            return Ok(());
        }
        let question = if edited {
            "¿Puedo modificar este documento tuyo?"
        } else {
            "Ya existe un documento con ese nombre. ¿Lo sustituyo?"
        };
        self.approve(question, &format!("{}\n\n{summary}", target.display())).await
    }

    /// `write_file` y `edit_file` estropearían estos formatos: se usa la
    /// herramienta que toca, o se explica cuál es.
    pub(super) async fn office_instead(&self, args: &Value, edit: bool) -> Option<Result<String>> {
        let path = PathBuf::from(args["path"].as_str()?.trim());
        let format = Format::parse(&path.extension()?.to_string_lossy())?;
        Some(match (format, edit) {
            (Format::Sheet, false) => {
                Err(anyhow::anyhow!("Para escribir un Excel usa create_spreadsheet, con «path» y «sheets»."))
            }
            (Format::Sheet, true) => {
                Err(anyhow::anyhow!("Para cambiar un Excel usa edit_spreadsheet, con «path» y «cells» o «append»."))
            }
            (_, false) => self.create_document(args).await,
            (_, true) => self.edit_document(args).await,
        })
    }
}

fn stem(path: &str) -> String {
    let name = path.rsplit(['/', '\\']).next().unwrap_or(path);
    name.rsplit_once('.').map_or(name, |(stem, _)| stem).to_string()
}

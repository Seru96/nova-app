//! Archivos del disco que el usuario ve dentro de Nova.

use super::{is_sensitive, read_text, ToolContext, ToolOutput};
use crate::agent_loop::text_arg;
use crate::office::{sheet, Format};
use crate::previews;
use crate::protocol::{new_id, Artifact, ArtifactKind};
use crate::{documents, pictures};
use anyhow::{bail, Context, Result};
use chrono::Utc;
use serde_json::Value;
use std::path::{Component, Path};

const SHOWN: &str = "El usuario ya lo ve en Nova, también en el móvil: no repitas el contenido.";

impl ToolContext<'_> {
    /// Enseña un archivo que ya existe, lo haya escrito Nova o no.
    pub(super) async fn show_file(&self, args: &Value) -> Result<ToolOutput> {
        text_arg(args, "path")?;
        let path = self.readable(args).await?;
        if path.is_dir() {
            bail!("{} es una carpeta. Indica un archivo.", path.display());
        }
        if pictures::is_picture(&path) {
            return self.show_image(args).await;
        }
        let known = self.known(&path)?;
        let office = path.extension().and_then(|extension| Format::parse(&extension.to_string_lossy()));
        let (kind, language, content) = if let Some(format) = office {
            let bytes = tokio::fs::read(&path).await.with_context(|| format!("no existe {}", path.display()))?;
            if let Some(known) = known.clone().filter(|known| !known.external) {
                if self.brain.store.wrote_file(&path, &bytes)? {
                    self.show(Artifact { updated_at: Utc::now(), ..known }, None)?;
                    return Ok(ToolOutput::text(format!("{} está a la vista. {SHOWN}", path.display())));
                }
            }
            let content = match documents::read(&path).await {
                Some(text) => text.with_context(|| format!("no se pudo leer {}", path.display()))?,
                None => bail!("Nova no sabe leer {}.", path.display()),
            };
            match format {
                Format::Word => (ArtifactKind::Word, None, content),
                Format::Pdf => (ArtifactKind::Pdf, None, content),
                Format::Sheet => {
                    let grid = tokio::task::spawn_blocking(move || sheet::load(&bytes).map(|sheets| sheet::grid(&sheets)));
                    (ArtifactKind::Sheet, None, grid.await.context("no se pudo preparar la hoja")??.to_string())
                }
            }
        } else {
            let content = read_text(&path).await?;
            if content.len() > previews::MAX_TEXT_BYTES {
                bail!("{} es demasiado grande para verlo en Nova. Ábrelo con open.", path.display());
            }
            let (kind, language) = previews::kind_of(&path).unwrap_or((ArtifactKind::Code, None));
            (kind, language, content)
        };
        // Lo que ya se enseñó como escrito por Nova lo sigue siendo mientras no cambie.
        let ours = known.as_ref().is_some_and(|known| !known.external && known.content == content);
        self.show_path(&path, known, kind, language, content, !ours)?;
        Ok(ToolOutput::text(format!("{} está a la vista. {SHOWN}", path.display())))
    }

    /// Enseña lo que el agente acaba de escribir, si es algo que se pueda ver.
    /// Devuelve lo que hay que contarle al modelo.
    /// `external` indica que parte del texto ya estaba y es del usuario.
    pub(super) fn show_written(&self, path: &Path, content: &str, external: bool) -> Result<&'static str> {
        self.refresh_pages(path)?;
        let inside = path.strip_prefix(&self.toolbox.workspace).unwrap_or(path);
        let internal = inside.components().any(|part| match part {
            Component::Normal(name) => name.to_string_lossy().starts_with('.') || name == "node_modules",
            _ => false,
        });
        let Some((kind, language)) = previews::kind_of(path) else { return Ok("") };
        if internal || content.len() > previews::MAX_TEXT_BYTES || is_sensitive(path) || self.is_own_data(path) {
            return Ok("");
        }
        self.show_path(path, self.known(path)?, kind, language, content.into(), external)?;
        Ok(SHOWN)
    }

    /// Una página que ya está a la vista cambia si cambian sus estilos o sus programas.
    pub(super) fn refresh_pages(&self, changed: &Path) -> Result<()> {
        if !previews::is_page_part(changed) {
            return Ok(());
        }
        for page in self.brain.store.artifacts(self.conversation_id)? {
            let Some(path) = page.path.clone().filter(|_| page.kind == ArtifactKind::Html) else { continue };
            let preview = self.bundled(Path::new(&path), &page.content);
            if preview != page.preview {
                self.show(Artifact { preview, updated_at: Utc::now(), ..page }, None)?;
            }
        }
        Ok(())
    }

    /// El mismo archivo en la misma conversación es una versión nueva.
    pub(super) fn known(&self, path: &Path) -> Result<Option<Artifact>> {
        let id = self.brain.store.file_artifact(self.conversation_id, path)?;
        let path = path.to_string_lossy();
        let artifacts = self.brain.store.artifacts(self.conversation_id)?;
        Ok(artifacts.into_iter().rev().find(|artifact| {
            Some(&artifact.id) == id.as_ref() || artifact.path.as_deref() == Some(path.as_ref())
        }))
    }

    fn bundled(&self, page: &Path, html: &str) -> Option<String> {
        let workspace = &self.toolbox.workspace;
        let root = if page.starts_with(workspace) { workspace } else { page.parent()? };
        previews::bundle(page, html, root, &|part| !is_sensitive(part) && !self.is_own_data(&super::clean_path(part)))
    }

    fn show_path(
        &self,
        path: &Path,
        known: Option<Artifact>,
        kind: ArtifactKind,
        language: Option<&str>,
        content: String,
        external: bool,
    ) -> Result<()> {
        // La copia guardada de un documento que ha cambiado ya no es la que se enseña.
        let id = known.filter(|known| !known.kind.is_file() || known.external == external).map_or_else(new_id, |known| known.id);
        let artifact = Artifact {
            id,
            conversation_id: self.conversation_id.into(),
            title: path.file_name().unwrap_or_default().to_string_lossy().into_owned(),
            kind,
            language: language.map(str::to_string),
            preview: if kind == ArtifactKind::Html { self.bundled(path, &content) } else { None },
            content,
            path: Some(path.to_string_lossy().into_owned()),
            image_sources: Vec::new(),
            from_photo: false,
            external,
            created_in: None,
            updated_at: Utc::now(),
        };
        self.show(artifact, None)
    }
}

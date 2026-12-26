//! Usar los servicios conectados, con los permisos que ha dado el usuario.

use super::*;
use crate::connectors::{folders, Kind, Permission, GITHUB};
use crate::model_engine::CANCELLED;

const ONCE: &str = "Permitir";
const ALWAYS: &str = "Permitir siempre";
const NO: &str = "No permitir";

/// «3» o «reunión», y lo largo en su propio párrafo.
fn readable(args: &Value) -> String {
    let line = |(name, value): (&String, &Value)| match value.as_str() {
        Some(text) if text.contains('\n') || text.len() > 80 => format!("{name}:\n{text}\n"),
        Some(text) => format!("{name}: {text}"),
        None => format!("{name}: {value}"),
    };
    args.as_object().map(|args| args.iter().map(line).collect::<Vec<_>>().join("\n")).unwrap_or_default()
}

impl ToolContext<'_> {
    pub(super) async fn use_connector(&self, tool: &ConnectorTool, args: &Value) -> Result<String> {
        let work = async {
            match tool.visible.as_str() {
                "github_publish" => self.upload_folder(tool, args).await,
                "github_download" => self.bring_repo(tool, args).await,
                _ => {
                    let question = format!("¿Dejo que Nova use «{}» en {}?", tool.info.title, tool.label);
                    let public = self.is_public(tool, args).await?;
                    let detail = if public { format!("{}\n\nLo podrá leer cualquiera: el repositorio es público.", readable(args)) } else { readable(args) };
                    self.permit(tool, &question, &detail, public).await?;
                    // Desde aquí hay textos de otros y datos del usuario.
                    self.mark_private();
                    self.taint();
                    self.state.mixed.store(true, Ordering::SeqCst);
                    if tool.connector != GITHUB {
                        return self.brain.connectors.call(tool, args).await;
                    }
                    let outcome = self.brain.connectors.github().await?.run(&tool.visible, args, self.cancel).await;
                    self.brain.connectors.note_problem(GITHUB, &outcome);
                    outcome
                }
            }
        };
        tokio::select! {
            outcome = work => outcome,
            () = self.cancel.cancelled() => bail!(CANCELLED),
        }
    }

    /// Escribir en un repositorio público no se puede recoger, y un texto ajeno podría
    /// pedir que se cuente ahí algo del usuario: se pregunta siempre.
    async fn is_public(&self, tool: &ConnectorTool, args: &Value) -> Result<bool> {
        if tool.connector != GITHUB || tool.info.kind != Kind::Write || self.brain.connectors.permission(tool) == Permission::Block {
            return Ok(false);
        }
        let repo = text_arg(args, "repo")?;
        let outcome = async { self.brain.connectors.github().await?.is_public(&repo).await }.await;
        self.brain.connectors.note_problem(GITHUB, &outcome);
        outcome
    }

    /// Error si el usuario dice que no. Con `always_ask`, da igual lo que haya permitido antes.
    async fn permit(&self, tool: &ConnectorTool, question: &str, detail: &str, always_ask: bool) -> Result<()> {
        // Puede haberlo cambiado, aquí o en Ajustes, desde que empezó el encargo.
        let permission = self.brain.connectors.permission(tool);
        if permission == Permission::Block {
            bail!("El usuario no permite esta acción. No lo intentes de otra forma.");
        }
        if permission == Permission::Allow && !always_ask {
            return Ok(());
        }
        if always_ask || tool.info.kind == Kind::Danger {
            return self.approve(question, detail).await;
        }
        let options = [ONCE, ALWAYS, NO].map(str::to_string).to_vec();
        let answer = self.intervene(InterventionKind::Question, question, Some(detail), options).await?;
        match answer {
            Some(InterventionAnswer::Approve) => Ok(()),
            Some(InterventionAnswer::Text { text }) => match text.trim() {
                ONCE => Ok(()),
                ALWAYS => self.brain.connectors.allow(&tool.connector, std::slice::from_ref(&tool.info.name), Permission::Allow),
                NO => bail!("El usuario no lo permite. No lo intentes de otra forma."),
                other => bail!("No se ha hecho. El usuario dice: {other}"),
            },
            Some(InterventionAnswer::Reject { reason }) => {
                bail!("El usuario no lo permite. {}", reason.unwrap_or_else(|| "No lo intentes de otra forma.".into()))
            }
            None => bail!("Nadie ha respondido, así que esto no se ha hecho. Cuenta en el resultado que ha quedado pendiente."),
        }
    }

    /// La carpeta que se sube. Nunca una con cosas de otros encargos o de medio equipo.
    async fn own_folder(&self, args: &Value) -> Result<PathBuf> {
        let folder = self.resolve(&text_arg(args, "path")?)?;
        if !folder.is_dir() {
            bail!("No existe la carpeta {}.", folder.display());
        }
        let shared = [self.toolbox.workspace.clone(), self.toolbox.workspace.join("proyectos"), self.toolbox.workspace.join(crate::builder::FOLDER)];
        if shared.contains(&folder) || SharedFolder::too_wide(&folder) || self.is_own_data(&folder) || app::is_app_state(&folder) {
            bail!("Elige la carpeta de una sola app o proyecto, no {}.", folder.display());
        }
        self.readable(args).await
    }

    async fn upload_folder(&self, tool: &ConnectorTool, args: &Value) -> Result<String> {
        let connectors = &self.brain.connectors;
        let folder = self.own_folder(args).await?;
        let link = connectors.link(&folder);
        let given = args["repo"].as_str().map(str::trim).filter(|name| !name.is_empty()).map(str::to_string);
        let repo = given.or_else(|| link.as_ref().map(|link| link.repo.clone())).unwrap_or_else(|| {
            crate::builder::app::slug(&folder.file_name().unwrap_or_default().to_string_lossy())
        });
        let root = folder.clone();
        let scan = tokio::task::spawn_blocking(move || folders::scan(&root)).await??;
        let kept = scan.kept.clone();
        let outcome = async {
            let github = connectors.github().await?;
            let repo = github.full_name(&repo).await?;
            let plan = github.plan(&repo, args["private"].as_bool().unwrap_or(true), link.as_ref(), scan).await?;
            anyhow::Ok((github, plan))
        }
        .await;
        connectors.note_problem(GITHUB, &outcome);
        let (github, plan) = outcome?;

        let first = if plan.new { "Primera versión" } else { "Cambios hechos con Nova" };
        let title = args["title"].as_str().map(str::trim).filter(|title| !title.is_empty()).unwrap_or(first);
        let title: String = title.lines().next().unwrap_or(first).chars().take(120).collect();
        let body = args["body"].as_str().unwrap_or_default().trim();
        let question = if plan.new { format!("¿Creo {} en GitHub y subo esto?", plan.repo) } else { format!("¿Subo esto a {}?", plan.repo) };
        let detail = format!("{title}\n{body}\n\nDe {}\nA {}", folder.display(), plan.summary);
        // Lo público no se puede recoger: siempre lo ve antes el usuario.
        self.permit(tool, &question, &detail, !plan.private).await?;
        let published = github.publish(plan, &title, body).await?;
        connectors.set_link(&folder, published.link)?;
        if kept.is_empty() {
            return Ok(published.text);
        }
        Ok(format!("{}\nNo se han subido, porque pueden llevar claves: {}.", published.text, kept.join(", ")))
    }

    async fn bring_repo(&self, tool: &ConnectorTool, args: &Value) -> Result<String> {
        let connectors = &self.brain.connectors;
        let github = connectors.github().await?;
        let repo = github.full_name(&text_arg(args, "repo")?).await?;
        self.permit(tool, &format!("¿Descargo {repo}?"), &readable(args), false).await?;
        let reference = args["ref"].as_str().map(str::trim).filter(|name| !name.is_empty());
        self.mark_private();
        self.taint();
        self.state.mixed.store(true, Ordering::SeqCst);
        let (zip, mut link, tree) = github.archive(&repo, reference).await?;
        let place = match &self.toolbox.project {
            Some(id) => crate::projects::folder(self.brain, id),
            None => self.toolbox.workspace.clone(),
        };
        std::fs::create_dir_all(&place)?;
        let place = clean_path(&place.canonicalize()?);
        let name = repo.rsplit('/').next().unwrap_or("repositorio");
        let folder = std::iter::once(name.to_string())
            .chain((2..100).map(|number| format!("{name}-{number}")))
            .map(|name| place.join(name))
            .find(|folder| folder.symlink_metadata().is_err())
            .context("ya hay demasiadas copias de ese repositorio")?;
        let root = folder.clone();
        link.absent = tokio::task::spawn_blocking(move || {
            std::fs::create_dir(&root)?;
            let unpacked = folders::unpack(&zip, &root);
            if unpacked.is_err() {
                // Solo lo que se acaba de crear aquí.
                std::fs::remove_dir_all(&root)?;
            }
            unpacked.map(|()| folders::absent(&root, &tree))
        })
        .await??;
        connectors.set_link(&folder, link)?;
        Ok(format!("{repo} está en {}. Para subir tus cambios usa github_publish con esa carpeta.", folder.display()))
    }
}

//! La memoria de una app: lo que Nova necesita saber de ella vive en su carpeta
//! y no en la conversación, para que cada tarea empiece limpia y lea solo lo suyo.
//!
//! `.nova/app.json` es el estado, que solo escribe este código. `memoria/` lo
//! cuenta en Markdown, para el usuario y para el modelo.

use super::{map, versions};
use crate::tools::clip;
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

pub const STATE: &str = ".nova";
const FILE: &str = "app.json";
/// Lo que se manda al modelo de las decisiones y de los errores.
const DECISIONS_SHOWN: usize = 2_000;
const MISTAKES_SHOWN: usize = 1_800;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum TaskState {
    #[default]
    Pending,
    Done,
    /// No ha salido ni después de varios intentos.
    Blocked,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Job {
    pub title: String,
    pub detail: String,
    pub files: Vec<String>,
    pub state: TaskState,
    /// Qué se hizo, o por qué no salió.
    pub note: String,
    /// Viene de partir otra que no salía: no se parte otra vez.
    pub split: bool,
}

#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct App {
    pub name: String,
    pub summary: String,
    pub skills: Vec<String>,
    /// Lo que tiene que poder hacer. Es lo que se comprueba al final.
    pub features: Vec<String>,
    pub jobs: Vec<Job>,
    /// Lo que ha ido pidiendo el usuario, tal cual.
    pub requests: Vec<String>,
    pub conversations: Vec<String>,
    /// Pruebas que ya han pasado alguna vez: no pueden desaparecer.
    pub tests: Vec<String>,
    /// Se ha hecho después de leer textos de terceros o datos del usuario.
    pub exposed: bool,
    #[serde(skip)]
    pub root: PathBuf,
}

impl App {
    pub fn load(root: &Path) -> Result<Self> {
        let path = root.join(STATE).join(FILE);
        let bytes = std::fs::read(&path).with_context(|| format!("no se pudo leer {}", path.display()))?;
        let mut app: Self = serde_json::from_slice(&bytes).with_context(|| format!("{} está dañado", path.display()))?;
        app.root = root.into();
        Ok(app)
    }

    /// Las apps que hay en una carpeta, la última que se ha tocado primero.
    pub fn all(place: &Path) -> Vec<Self> {
        let mut found: Vec<_> = std::fs::read_dir(place)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| {
                let root = entry.path();
                let when = std::fs::metadata(root.join(STATE).join(FILE)).ok()?.modified().ok()?;
                match Self::load(&root) {
                    Ok(app) => Some((when, app)),
                    Err(error) => {
                        tracing::warn!(%error, "app ilegible");
                        None
                    }
                }
            })
            .collect();
        found.sort_by_key(|(when, _)| std::cmp::Reverse(*when));
        found.into_iter().map(|(_, app)| app).collect()
    }

    pub fn save(&self) -> Result<()> {
        let folder = self.root.join(STATE);
        std::fs::create_dir_all(&folder)?;
        let temporary = folder.join("app.tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&temporary, folder.join(FILE)).context("no se pudo guardar el estado de la app")?;
        let memory = self.memory();
        std::fs::create_dir_all(&memory)?;
        std::fs::write(memory.join("plan.md"), self.plan_text())?;
        std::fs::write(memory.join("mapa.md"), format!("# Mapa del código\n\n{}\n", map::draw(&self.root, usize::MAX)))?;
        Ok(())
    }

    fn memory(&self) -> PathBuf {
        self.root.join(versions::MEMORY)
    }

    pub fn next(&self) -> Option<usize> {
        self.jobs.iter().position(|job| job.state == TaskState::Pending)
    }

    pub fn count(&self, state: TaskState) -> usize {
        self.jobs.iter().filter(|job| job.state == state).count()
    }

    fn plan_text(&self) -> String {
        let list = |items: &[String]| items.iter().map(|item| format!("- {item}\n")).collect::<String>();
        let jobs: String = self
            .jobs
            .iter()
            .map(|job| {
                let mark = if job.state == TaskState::Done { "x" } else { " " };
                let blocked = if job.state == TaskState::Blocked { " (no ha salido)" } else { "" };
                let note = if job.note.is_empty() { String::new() } else { format!("  {}\n", job.note.replace('\n', " ")) };
                format!("- [{mark}] **{}**{blocked}: {}\n{note}", job.title, job.detail.replace('\n', " "))
            })
            .collect();
        format!(
            "# {}\n\n{}\n\n## Lo que has pedido\n\n{}\n## Lo que tiene que hacer\n\n{}\n## Tareas\n\n{jobs}",
            self.name,
            self.summary,
            list(&self.requests),
            list(&self.features)
        )
    }

    fn append(&self, file: &str, title: &str, line: &str) -> Result<()> {
        let folder = self.memory();
        std::fs::create_dir_all(&folder)?;
        let path = folder.join(file);
        let mut text = match std::fs::read_to_string(&path) {
            Ok(text) => text,
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => format!("# {title}\n\n"),
            Err(error) => return Err(error).with_context(|| format!("no se pudo leer {}", path.display())),
        };
        let line = format!("- {}\n", line.trim().replace('\n', " "));
        if !text.contains(&line) {
            if !text.ends_with('\n') {
                text.push('\n');
            }
            text.push_str(&line);
            std::fs::write(&path, text).with_context(|| format!("no se pudo escribir {}", path.display()))?;
        }
        Ok(())
    }

    pub fn decide(&self, text: &str) -> Result<()> {
        self.append("decisiones.md", "Decisiones y normas", &clip(text, 400))
    }

    pub fn learn(&self, text: &str) -> Result<()> {
        self.append("errores.md", "Errores resueltos", &clip(text, 600))
    }

    /// Lo último de un archivo de la memoria, sin su título.
    fn recent(&self, file: &str, room: usize) -> String {
        let text = std::fs::read_to_string(self.memory().join(file)).unwrap_or_default();
        let (mut lines, mut size) = (Vec::new(), 0);
        for line in text.lines().filter(|line| !line.starts_with('#') && !line.trim().is_empty()).rev() {
            size += line.chars().count() + 1;
            if size > room {
                break;
            }
            lines.push(line);
        }
        lines.reverse();
        lines.join("\n")
    }

    /// Lo que necesita saber quien trabaja en la app, sin el código.
    pub fn brief(&self, current: Option<usize>, room: usize) -> String {
        let mut text = format!("APP: {}. {}\n\nTIENE QUE:\n", self.name, self.summary);
        for feature in &self.features {
            text.push_str(&format!("- {feature}\n"));
        }
        text.push_str("\nPLAN:\n");
        for (index, job) in self.jobs.iter().enumerate() {
            let state = match job.state {
                _ if current == Some(index) => "AHORA",
                TaskState::Done => "hecha",
                TaskState::Blocked => "no ha salido",
                TaskState::Pending => "pendiente",
            };
            text.push_str(&format!("{}. [{state}] {}\n", index + 1, job.title));
        }
        for (file, title, most) in
            [("decisiones.md", "DECISIONES Y NORMAS", DECISIONS_SHOWN), ("errores.md", "ERRORES YA RESUELTOS, PARA NO REPETIRLOS", MISTAKES_SHOWN)]
        {
            let recent = self.recent(file, most);
            if !recent.is_empty() {
                text.push_str(&format!("\n{title}:\n{recent}\n"));
            }
        }
        let left = room.saturating_sub(text.chars().count()).max(800);
        text.push_str(&format!("\nMAPA DEL CÓDIGO:\n{}\n", map::draw(&self.root, left)));
        text
    }
}

/// Nombre de carpeta a partir del de la app.
pub fn slug(name: &str) -> String {
    let plain = crate::requested_files::simple(name).replace('ñ', "n");
    let words: Vec<&str> = plain.split(|c: char| !c.is_ascii_alphanumeric()).filter(|word| !word.is_empty()).take(5).collect();
    let slug: String = words.join("-").chars().take(40).collect();
    if slug.is_empty() { "app".into() } else { slug }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn memory_survives_in_files_and_only_the_recent_part_is_sent() {
        let folder = tempfile::tempdir().unwrap();
        let root = folder.path().join("tareas");
        let mut app = App { name: "Tareas".into(), root: root.clone(), ..Default::default() };
        app.jobs = vec![
            Job { title: "Lista".into(), state: TaskState::Done, ..Default::default() },
            Job { title: "Filtros".into(), ..Default::default() },
        ];
        app.save().unwrap();
        app.decide("Los datos van en localStorage").unwrap();
        app.decide("Los datos van en localStorage").unwrap();
        for n in 0..100 {
            app.learn(&format!("fallo número {n} con una explicación algo larga")).unwrap();
        }
        let again = App::load(&root).unwrap();
        assert_eq!(again.next(), Some(1));
        let brief = again.brief(Some(1), 10_000);
        assert!(brief.contains("1. [hecha] Lista") && brief.contains("2. [AHORA] Filtros"), "{brief}");
        assert_eq!(brief.matches("localStorage").count(), 1);
        assert!(brief.contains("número 99") && !brief.contains("número 3 "), "{brief}");
        let plan = std::fs::read_to_string(root.join("memoria/plan.md")).unwrap();
        assert!(plan.contains("- [x] **Lista**") && plan.contains("- [ ] **Filtros**"));
        assert_eq!(App::all(folder.path()).len(), 1);
    }

    #[test]
    fn folders_have_plain_names() {
        assert_eq!(slug("¡Gestión de Tareas, versión Ñandú!"), "gestion-de-tareas-version-nandu");
        assert_eq!(slug("../.."), "app");
    }
}

//! Lo que puede hacer quien programa una app. Todo se queda en su carpeta.

use super::{autonomy, clean_path, clip, read_text, write_text, McpTool, ToolContext, ToolOutput, Toolbox, MAX_OUTPUT_CHARS};
use crate::agent_loop::text_arg;
use crate::autonomy::Everyday;
use crate::brain::Brain;
use crate::builder::{BASE_STYLE, app::STATE, checks::{known_mistake, tidy, unfinished}};
use crate::settings::ComputerMode;
use anyhow::{bail, Context, Result};
use serde_json::Value;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

/// Un archivo de este tamaño no debería encoger de golpe a menos de la mitad.
const LONG_FILE: usize = 60;

impl Toolbox {
    /// La carpeta de trabajo es la de la app: ahí van las rutas y los comandos.
    pub fn for_app(brain: &Brain, root: &Path) -> Result<Self> {
        Ok(Self {
            app: true,
            project: None,
            rules: String::new(),
            can_distribute: false,
            can_build: false,
            skills: Vec::new(),
            workspace: clean_path(&root.canonicalize()?),
            folders: brain
                .settings()
                .agent
                .folders
                .iter()
                .filter_map(|folder| Some((clean_path(&folder.location().ok()?.canonicalize().ok()?), false)))
                .collect(),
            mail: false,
            screen_only: false,
            computer: ComputerMode::Off,
            cloud: Default::default(),
            looked: Default::default(),
            control: Default::default(),
            screen: Default::default(),
            mcp: Vec::<McpTool>::new(),
            connectors: Vec::new(),
            connector_lines: Vec::new(),
        })
    }
}

/// Dónde está `old`, aunque el modelo haya cambiado la sangría o los espacios
/// del final. Solo vale si hay un único sitio.
fn similar(text: &str, old: &str) -> Option<std::ops::Range<usize>> {
    let wanted: Vec<&str> = old.trim_matches('\n').lines().map(str::trim).collect();
    if wanted.iter().all(|line| line.is_empty()) {
        return None;
    }
    let mut starts = vec![0];
    starts.extend(text.match_indices('\n').map(|(at, _)| at + 1));
    let lines: Vec<&str> = text.split('\n').map(str::trim).collect();
    let mut places = (0..lines.len().saturating_sub(wanted.len() - 1)).filter(|&at| lines[at..at + wanted.len()] == wanted[..]);
    let first = places.next()?;
    if places.next().is_some() {
        return None;
    }
    let end = starts.get(first + wanted.len()).map_or(text.len(), |next| next - 1);
    Some(starts[first]..end)
}

/// Como `similar`, cuando ha juntado varias líneas en una o al revés: compara todo menos
/// los espacios. Pide un fragmento largo para no confundirse de sitio.
fn squeezed(text: &str, old: &str) -> Option<std::ops::Range<usize>> {
    let letters = |text: &str| -> Vec<(usize, char)> { text.char_indices().filter(|(_, letter)| !letter.is_whitespace()).collect() };
    let (all, wanted) = (letters(text), letters(old));
    if wanted.len() < 20 {
        return None;
    }
    let mut places = all.windows(wanted.len()).filter(|part| part.iter().zip(&wanted).all(|(a, b)| a.1 == b.1));
    let first = places.next()?;
    if places.next().is_some() {
        return None;
    }
    let (end, letter) = *first.last()?;
    Some(first[0].0..end + letter.len_utf8())
}

/// Un modelo pequeño escapa a veces dos veces el código, y todo el archivo llega
/// en una línea con `\n` escritos. Con más de uno y ningún salto de verdad, es eso.
fn with_real_lines(args: &Value) -> Value {
    let mut args = args.clone();
    for name in ["content", "old", "new"] {
        let Some(text) = args[name].as_str() else { continue };
        if !text.contains('\n') && text.matches("\\n").count() > 1 {
            let plain = serde_json::from_str::<String>(&format!("\"{text}\""));
            args[name] = plain.unwrap_or_else(|_| text.replace("\\n", "\n").replace("\\t", "\t").replace("\\\"", "\"")).into();
        }
    }
    args
}

impl ToolContext<'_> {
    /// Un archivo de la app. Nunca su estado ni sus copias.
    async fn app_file(&self, args: &Value, content: &str) -> Result<PathBuf> {
        let path = self.resolve(&text_arg(args, "path")?)?;
        if !path.starts_with(&self.toolbox.workspace) || path == self.toolbox.workspace {
            bail!("Aquí solo se cambian los archivos de la app. Usa una ruta relativa, como «app.js».");
        }
        self.writable(&path.display().to_string(), content).await
    }

    pub(super) async fn app_tool(&self, name: &str, args: &Value) -> Result<ToolOutput> {
        let args = &with_real_lines(args);
        let text = match name {
            "read_file" => return self.read_file(args).await,
            "search_files" => self.search_files(args).await?,
            "run_command" => self.run_command(args).await?,
            "write_file" => {
                let content = args["content"].as_str().context("falta el argumento «content»")?;
                self.refuse_gaps(content)?;
                let path = self.app_file(args, content).await?;
                if self.inside(&path) == BASE_STYLE && path.exists() {
                    bail!(
                        "{BASE_STYLE} ya está hecho y no se reescribe. Lo que le falte a esta app va en estilo.css, corto y \
                         cargado después. Para cambiar un color usa edit_file."
                    );
                }
                let before = read_text(&path).await.map(|text| text.lines().count()).unwrap_or_default();
                let now = content.lines().count();
                if before >= LONG_FILE && now * 2 < before {
                    bail!(
                        "El archivo tiene {before} líneas y lo que mandas solo {now}: se perdería código. Para cambiar una \
                         parte usa edit_file. Para añadir al final usa append_file. Si de verdad sobra, bórralo antes con \
                         delete_file."
                    );
                }
                let content = &self.tidy(&path, content.into());
                write_text(&path, content).await?;
                format!("Guardado {} ({now} líneas).{}", self.inside(&path), self.warning(&path, content))
            }
            "append_file" => {
                let content = args["content"].as_str().filter(|text| !text.is_empty()).context("falta el argumento «content»")?;
                self.refuse_gaps(content)?;
                let path = self.app_file(args, content).await?;
                let mut text = if path.exists() { read_text(&path).await? } else { String::new() };
                if !text.is_empty() && !text.ends_with('\n') {
                    text.push('\n');
                }
                text.push_str(content);
                let text = self.tidy(&path, text);
                write_text(&path, &text).await?;
                format!("Añadido a {}, que ya tiene {} líneas.{}", self.inside(&path), text.lines().count(), self.warning(&path, &text))
            }
            "edit_file" => {
                let old = args["old"].as_str().filter(|old| !old.trim().is_empty()).context("falta el argumento «old»")?;
                let new = args["new"].as_str().context("falta el argumento «new»")?;
                self.refuse_gaps(new)?;
                let path = self.app_file(args, new).await?;
                let text = read_text(&path).await?;
                let place = match text.matches(old).count() {
                    1 => text.find(old).map(|at| at..at + old.len()),
                    0 => similar(&text, old).or_else(|| squeezed(&text, old)),
                    times => bail!("El texto de «old» aparece {times} veces. Añade contexto para que sea único."),
                };
                let Some(place) = place else {
                    bail!("El texto de «old» no está en el archivo. Léelo de nuevo y copia el fragmento exacto, o reescribe el archivo entero con write_file.");
                };
                let text = self.tidy(&path, format!("{}{new}{}", &text[..place.start], &text[place.end..]));
                write_text(&path, &text).await?;
                format!("Cambiado {}.{}", self.inside(&path), self.warning(&path, &text))
            }
            "delete_file" => {
                let path = self.app_file(args, "").await?;
                if !path.is_file() {
                    bail!("{} no es un archivo de la app.", self.inside(&path));
                }
                tokio::fs::remove_file(&path).await?;
                format!("Borrado {}.", self.inside(&path))
            }
            _ => bail!("No existe la acción «{name}»."),
        };
        Ok(ToolOutput::text(clip(&text, MAX_OUTPUT_CHARS)))
    }

    fn inside(&self, path: &Path) -> String {
        path.strip_prefix(&self.toolbox.workspace).unwrap_or(path).display().to_string()
    }

    fn tidy(&self, path: &Path, text: String) -> String {
        tidy(&self.toolbox.workspace, &self.inside(path), text)
    }

    fn warning(&self, path: &Path, text: &str) -> String {
        let found = known_mistake(&self.toolbox.workspace, &self.inside(path), text);
        found.map(|text| format!(" Pero así no va a funcionar. {text}")).unwrap_or_default()
    }

    fn refuse_gaps(&self, content: &str) -> Result<()> {
        if let Some((line, code)) = unfinished(content) {
            bail!("La línea {line} deja código sin escribir («{code}»). No se ha guardado: manda el código completo, sin resumir nada.");
        }
        Ok(())
    }

    /// Una orden de la app, con los permisos de siempre.
    pub(crate) async fn command(&self, args: &Value) -> Result<String> {
        self.run_command(args).await
    }

    /// Tras leer textos ajenos, ejecutar el código de la app se pregunta una vez
    /// para todo el trabajo y no en cada prueba. Solo las órdenes conocidas que
    /// se quedan en su carpeta.
    pub(super) async fn app_approved(&self, line: &str) -> Result<bool> {
        if !self.toolbox.app || autonomy::everyday(line, &self.toolbox.workspace) == Everyday::No {
            return Ok(false);
        }
        if !self.state.approved_app.load(Ordering::SeqCst) {
            self.approve(
                "¿Dejo que Nova ejecute el código de esta app mientras la hace? Antes ha leído contenido externo o datos \
                 tuyos. Vale para las pruebas de todo este trabajo.",
                &format!("{}\n\nPrimera orden: {line}", self.toolbox.workspace.display()),
            )
            .await?;
            self.state.approved_app.store(true, Ordering::SeqCst);
        }
        Ok(true)
    }

    /// Enseña en el chat la página de la app.
    pub(crate) async fn show_page(&self, path: &Path) -> Result<()> {
        let html = read_text(path).await?;
        self.show_written(path, &html, false)?;
        Ok(())
    }
}

/// Nadie toca a mano el estado ni las copias de una app.
pub(super) fn is_app_state(path: &Path) -> bool {
    path.components().any(|part| part.as_os_str() == STATE)
}


#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn code_escaped_twice_gets_its_lines_back() {
        let args = with_real_lines(&serde_json::json!({ "path": "a.js", "content": r#"let a = \"x\";\nlet b;\n"#, "old": "di(\"a\\n\")" }));
        assert_eq!(args["content"], "let a = \"x\";\nlet b;\n");
        assert_eq!(args["old"], "di(\"a\\n\")");
        assert_eq!(with_real_lines(&serde_json::json!({ "content": "a \"b\"\\nc\\n" }))["content"], "a \"b\"\nc\n");
    }

    #[test]
    fn an_edit_forgives_the_spaces_but_not_the_doubt() {
        let text = "function a() {\n    return 1;\n}\nfunction b() {\n    return 2;\n}\n";
        let place = similar(text, "function b() {\n  return 2;  \n}").unwrap();
        assert_eq!(&text[place], "function b() {\n    return 2;\n}");
        assert!(similar(text, "}").is_none(), "aparece dos veces");
        assert!(similar(text, "return 3;").is_none() && similar(text, "\n").is_none());
        assert_eq!(similar("a\nb", "b"), Some(2..3));

        let style = "p { color: red; }\n#vacío {\n  display: none;\n  margin: 0;\n}\n";
        let place = squeezed(style, "#vacío { display: none; margin: 0; }").unwrap();
        assert_eq!(&style[place], "#vacío {\n  display: none;\n  margin: 0;\n}");
        assert!(squeezed(&style.repeat(2), "#vacío { display: none; margin: 0; }").is_none() && squeezed(style, "p {color: red;}").is_none());
    }
}

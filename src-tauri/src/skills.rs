//! Skills: guías que Nova lee solo cuando le hacen falta. Son carpetas con un
//! `SKILL.md`, el mismo formato que usan otros agentes, así que se pueden copiar
//! de uno a otro.

use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

/// Las que trae Nova. Son para hacer apps.
const BUILT_IN: &[&str] = &[
    include_str!("skills/app-web.md"),
    include_str!("skills/juego-web.md"),
    include_str!("skills/python.md"),
    include_str!("skills/node.md"),
];
pub const MAX_DESCRIPTION: usize = 300;
pub const MAX_BODY: usize = 20_000;
const MAX_SKILLS: usize = 50;

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Skill {
    pub name: String,
    pub description: String,
    pub content: String,
    /// La ha puesto el usuario. Las demás vienen con Nova y no se cambian.
    #[serde(default)]
    pub mine: bool,
}

fn folder(data_dir: &Path) -> PathBuf {
    data_dir.join("skills")
}

fn valid_name(name: &str) -> bool {
    (1..=64).contains(&name.len())
        && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-')
        && !name.starts_with('-')
        && !name.ends_with('-')
}

/// Lee la cabecera entre `---` y el texto que la sigue.
fn parse(text: &str) -> Result<Skill> {
    let text = text.trim_start_matches('\u{feff}').replace("\r\n", "\n");
    let (header, content) = text
        .strip_prefix("---\n")
        .and_then(|rest| rest.split_once("\n---"))
        .context("falta la cabecera con «name» y «description»")?;
    let field = |name: &str| -> Option<String> {
        let mut lines = header.lines().skip_while(|line| !line.starts_with(&format!("{name}:")));
        let first = lines.next()?.split_once(':')?.1.trim().to_string();
        // Un texto largo puede seguir en las líneas de debajo, con sangría.
        let rest: Vec<&str> = lines.take_while(|line| line.starts_with([' ', '\t'])).map(str::trim).collect();
        let first = if [">", ">-", "|", "|-"].contains(&first.as_str()) { String::new() } else { first };
        let value = std::iter::once(first.as_str()).chain(rest).filter(|part| !part.is_empty()).collect::<Vec<_>>().join(" ");
        Some(value.trim_matches(['"', '\'']).to_string()).filter(|value| !value.is_empty())
    };
    Ok(Skill {
        name: field("name").context("falta «name»")?,
        description: field("description").context("falta «description»")?.chars().take(MAX_DESCRIPTION).collect(),
        content: content.trim_start_matches('-').trim().chars().take(MAX_BODY).collect(),
        mine: false,
    })
}

pub fn built_in() -> Vec<Skill> {
    BUILT_IN.iter().map(|text| parse(text).expect("las skills de Nova están bien escritas")).collect()
}

/// Las del usuario. Una mal escrita se salta, no estropea las demás.
pub fn own(data_dir: &Path) -> Vec<Skill> {
    let mut found: Vec<Skill> = std::fs::read_dir(folder(data_dir))
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|entry| {
            let text = std::fs::read_to_string(entry.path().join("SKILL.md")).ok()?;
            let name = entry.file_name().to_string_lossy().into_owned();
            match parse(&text) {
                // Manda el nombre de la carpeta, que es el que la distingue.
                Ok(skill) if valid_name(&name) => Some(Skill { name, mine: true, ..skill }),
                Ok(_) => None,
                Err(error) => {
                    tracing::warn!(%error, name, "skill ilegible");
                    None
                }
            }
        })
        .collect();
    found.sort_by(|a, b| a.name.cmp(&b.name));
    found.truncate(MAX_SKILLS);
    found
}

/// Todas. Una del usuario con el mismo nombre sustituye a la de Nova.
pub fn all(data_dir: &Path) -> Vec<Skill> {
    let own = own(data_dir);
    let mut found: Vec<Skill> =
        built_in().into_iter().filter(|skill| !own.iter().any(|mine| mine.name == skill.name)).collect();
    found.extend(own);
    found
}

pub fn save(data_dir: &Path, name: &str, description: &str, content: &str) -> Result<Skill> {
    let description = description.split_whitespace().collect::<Vec<_>>().join(" ");
    if !valid_name(name) {
        bail!("El nombre de una skill solo lleva minúsculas sin acentos, números y guiones.");
    }
    if description.is_empty() || description.chars().count() > MAX_DESCRIPTION {
        bail!("Explica cuándo se usa la skill en {MAX_DESCRIPTION} caracteres como mucho.");
    }
    if content.trim().is_empty() || content.chars().count() > MAX_BODY {
        bail!("Escribe las instrucciones de la skill, con {MAX_BODY} caracteres como mucho.");
    }
    let place = folder(data_dir).join(name);
    if !place.exists() && own(data_dir).len() >= MAX_SKILLS {
        bail!("Ya tienes {MAX_SKILLS} skills. Borra alguna antes.");
    }
    std::fs::create_dir_all(&place)?;
    let text = format!("---\nname: {name}\ndescription: {description}\n---\n{}\n", content.trim());
    let temporary = place.join("SKILL.tmp");
    std::fs::write(&temporary, text)?;
    std::fs::rename(&temporary, place.join("SKILL.md")).context("no se pudo guardar la skill")?;
    Ok(Skill { name: name.into(), description, content: content.trim().into(), mine: true })
}

/// Quita la skill del usuario. Si la carpeta tiene más archivos suyos, se quedan.
pub fn remove(data_dir: &Path, name: &str) -> Result<()> {
    if !valid_name(name) {
        bail!("Esa skill no existe.");
    }
    let place = folder(data_dir).join(name);
    std::fs::remove_file(place.join("SKILL.md")).context("Esa skill no existe.")?;
    // Falla si no está vacía, y entonces no hay que tocarla.
    let _ = std::fs::remove_dir(&place);
    Ok(())
}

/// Lista para las instrucciones de un modelo.
pub fn list(skills: &[Skill]) -> String {
    skills.iter().map(|skill| format!("- {}: {}\n", skill.name, skill.description)).collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn skills_from_other_agents_are_understood() {
        let skill = parse("---\r\nname: x\r\ndescription: >-\r\n  Usa esto\r\n  a veces\r\nlicense: MIT\r\n---\r\n\r\n# Hola\r\n").unwrap();
        assert_eq!((skill.description.as_str(), skill.content.as_str()), ("Usa esto a veces", "# Hola"));
        assert!(parse("# Sin cabecera").is_err());
        let names: Vec<_> = built_in().into_iter().map(|skill| skill.name).collect();
        assert_eq!(names, ["app-web", "juego-web", "python", "node"]);
    }

    #[test]
    fn own_skills_are_saved_replace_ours_and_are_removed() {
        let folder = tempfile::tempdir().unwrap();
        let data = folder.path();
        save(data, "python", "La mía", "Usa Django").unwrap();
        for name in ["../fuera", "Con Mayúsculas", "", "-a"] {
            assert!(save(data, name, "x", "y").is_err(), "{name}");
        }
        let found = all(data);
        assert_eq!(found.len(), 4);
        assert!(found.iter().any(|skill| skill.name == "python" && skill.mine && skill.content == "Usa Django"));
        std::fs::write(data.join("skills/python/extra.txt"), "mío").unwrap();
        remove(data, "python").unwrap();
        assert!(own(data).is_empty() && data.join("skills/python/extra.txt").exists());
        assert!(remove(data, "../x").is_err());
    }
}

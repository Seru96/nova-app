use crate::client::{normalize_url, ConnectionMode};
use anyhow::{Context, Result};
use serde::{Deserialize, Serialize};
use std::{fs, path::Path};

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Computer {
    pub id: String,
    pub name: String,
    pub url: String,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct Profile {
    pub mode: ConnectionMode,
    #[serde(default)]
    pub selected: Option<String>,
    #[serde(default)]
    pub computers: Vec<Computer>,
}

impl Profile {
    pub fn read(path: &Path) -> Result<Self> {
        let bytes = match fs::read(path) {
            Ok(bytes) => bytes,
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
                return Ok(Self { mode: ConnectionMode::Remote, selected: None, computers: vec![] });
            }
            Err(e) => return Err(e.into()),
        };
        let value: serde_json::Value = serde_json::from_slice(&bytes)?;
        let mut profile: Self = serde_json::from_value(value.clone())?;
        if profile.mode == ConnectionMode::Remote && value.get("computers").is_none() {
            let url = normalize_url(value["url"].as_str().context("Falta la dirección")?)?;
            profile.selected = Some("remote".into());
            profile.computers.push(Computer {
                id: "remote".into(),
                name: url.host_str().context("Falta el nombre del equipo")?.into(),
                url: url.to_string(),
            });
        }
        Ok(profile)
    }

    pub fn find(&self, id: &str) -> Option<&Computer> {
        self.computers.iter().find(|c| c.id == id)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let tmp = path.with_extension("tmp");
        fs::write(&tmp, serde_json::to_vec_pretty(self)?)?;
        fs::rename(tmp, path).context("No se pudo guardar la conexión")
    }
}

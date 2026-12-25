//! Ajustes del Nodo Cerebro. Los secretos no están aquí: viven en el llavero.

use crate::protocol::DEFAULT_PORT;
use anyhow::{bail, Context, Result};
use serde::{Deserialize, Serialize};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct Settings {
    pub node_name: String,
    pub images: ImageSettings,
    pub engine: EngineSettings,
    pub agent: AgentSettings,
    pub computer: ComputerSettings,
    pub watcher: WatcherSettings,
    pub bridge: BridgeSettings,
    pub server: ServerSettings,
}

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ImageSource {
    #[default]
    Auto,
    Local,
    Openai,
    Gemini,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ImageSettings {
    pub source: ImageSource,
    pub openai_model: String,
    pub gemini_model: String,
    pub cloud_without_asking: bool,
}

impl Default for ImageSettings {
    fn default() -> Self {
        Self {
            source: ImageSource::Auto,
            openai_model: "gpt-image-2.6-flare".into(),
            gemini_model: "gemini-nano-banana-3".into(),
            cloud_without_asking: false,
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum EnginePolicy {
    /// Nada sale del equipo.
    Local,
    /// Local por defecto; la nube resuelve lo complejo o lo que no cabe.
    Hybrid,
    /// Chat y agentes en la nube. El correo sigue en local.
    Cloud,
}

pub use crate::engine::CloudProvider;

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct CustomModel {
    pub path: String,
    /// Su propio proyector de visión, o vacío.
    pub mmproj: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct EngineSettings {
    pub policy: EnginePolicy,
    /// La política que había antes de elegir la nube: se recupera al volver a un
    /// modelo del equipo, para no perder un «Solo local».
    pub local_policy: EnginePolicy,
    pub model_path: String,
    /// Proyector de visión (`mmproj-*.gguf`) del modelo local.
    pub mmproj_path: String,
    /// Modelos que el usuario ha usado por su ruta, fuera de la carpeta de Nova.
    pub custom_models: Vec<CustomModel>,
    /// Carpetas del usuario donde Nova busca modelos.
    pub model_folders: Vec<String>,
    pub embedding_model_path: String,
    pub context_size: u32,
    /// Capas en la GPU. 999 equivale a todas; 0 fuerza la CPU.
    pub gpu_layers: u32,
    pub idle_unload_secs: u64,
    pub cloud_provider: CloudProvider,
    pub claude_model: String,
    pub openai_model: String,
    pub openai_base_url: String,
    pub gemini_model: String,
}

impl Default for EngineSettings {
    fn default() -> Self {
        Self {
            policy: EnginePolicy::Hybrid,
            local_policy: EnginePolicy::Hybrid,
            model_path: String::new(),
            mmproj_path: String::new(),
            custom_models: Vec::new(),
            model_folders: Vec::new(),
            embedding_model_path: String::new(),
            context_size: 16_384,
            gpu_layers: 999,
            idle_unload_secs: 600,
            cloud_provider: CloudProvider::Claude,
            claude_model: "claude-opus-5-6".into(),
            openai_model: "gpt-6.3-astra".into(),
            openai_base_url: "https://api.openai.com/v1".into(),
            gemini_model: "gemini-3.8-flash".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct AgentSettings {
    pub max_depth: u32,
    pub max_steps: u32,
    /// Carpeta donde el agente escribe sin pedir permiso.
    pub workspace: String,
    /// Carpetas propias que el usuario pone a disposición del agente.
    pub folders: Vec<SharedFolder>,
    pub shell_timeout_secs: u64,
    /// Pide permiso también para los comandos que parecen inofensivos.
    pub approve_all_commands: bool,
    /// Actúa sin preguntar en lo cotidiano. Las reglas están en `autonomy`.
    pub auto_mode: bool,
    pub mcp_servers: Vec<McpServer>,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            max_depth: 3,
            max_steps: 30,
            workspace: String::new(),
            folders: Vec::new(),
            shell_timeout_secs: 120,
            approve_all_commands: false,
            auto_mode: false,
            mcp_servers: Vec::new(),
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct SharedFolder {
    pub path: String,
    /// Puede crear y cambiar archivos dentro sin preguntar cada vez.
    pub write: bool,
}

impl SharedFolder {
    /// Ruta absoluta, con `~` ya resuelto.
    pub fn location(&self) -> Result<PathBuf> {
        let text = self.path.trim();
        let path = match text.strip_prefix("~/").or_else(|| text.strip_prefix("~\\")) {
            Some(rest) => home().context("no sé cuál es la carpeta personal")?.join(rest),
            None => PathBuf::from(text),
        };
        if !path.is_absolute() {
            bail!("Escribe la ruta completa de la carpeta «{text}».");
        }
        Ok(path)
    }

    /// `true` si es la carpeta personal entera o algo que la contiene.
    pub fn too_wide(path: &Path) -> bool {
        path.parent().is_none() || home().is_some_and(|home| home.starts_with(path))
    }
}

pub fn home() -> Option<PathBuf> {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map(PathBuf::from)
}

#[derive(Debug, Clone, Default, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct McpServer {
    pub name: String,
    pub command: String,
    pub args: Vec<String>,
    pub enabled: bool,
    /// Sus herramientas se ejecutan sin preguntar.
    pub trusted: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ComputerMode {
    Off,
    /// Mira la pantalla y señala dónde actuaría, sin tocar nada.
    DryRun,
    Live,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ComputerSettings {
    pub mode: ComputerMode,
    pub overlay: bool,
    pub max_actions: u32,
    /// Tapa las ventanas de gestores de contraseñas en las capturas.
    pub hide_password_managers: bool,
}

impl Default for ComputerSettings {
    fn default() -> Self {
        Self {
            mode: ComputerMode::DryRun,
            overlay: true,
            max_actions: 80,
            hide_password_managers: true,
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct WatcherSettings {
    pub enabled: bool,
    pub interval_minutes: u32,
    pub unanswered_hours: u32,
    pub interests: Vec<String>,
    /// Remitentes o dominios que siempre importan.
    pub vip_senders: Vec<String>,
    pub rules: Vec<String>,
    /// Permite usar la API en la nube para leer el correo.
    pub allow_cloud_email: bool,
    pub gmail_client_id: String,
    pub outlook_client_id: String,
    pub outlook_tenant: String,
}

impl Default for WatcherSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            interval_minutes: 5,
            unanswered_hours: 24,
            interests: Vec::new(),
            vip_senders: Vec::new(),
            rules: Vec::new(),
            allow_cloud_email: false,
            gmail_client_id: String::new(),
            outlook_client_id: String::new(),
            outlook_tenant: "common".into(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct BridgeSettings {
    pub telegram_enabled: bool,
    pub telegram_chat_id: Option<i64>,
    pub ntfy_enabled: bool,
    pub ntfy_url: String,
    pub ntfy_topic: String,
}

impl Default for BridgeSettings {
    fn default() -> Self {
        Self {
            telegram_enabled: false,
            telegram_chat_id: None,
            ntfy_enabled: false,
            ntfy_url: "https://ntfy.sh".into(),
            ntfy_topic: String::new(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default)]
pub struct ServerSettings {
    pub port: u16,
    /// Escucha en la IP de Tailscale de este equipo.
    pub expose_tailscale: bool,
    /// Escucha también en la red local, donde el tráfico no va cifrado.
    pub expose_lan: bool,
}

impl Default for ServerSettings {
    fn default() -> Self {
        Self { port: DEFAULT_PORT, expose_tailscale: true, expose_lan: false }
    }
}

impl Settings {
    pub fn load(path: &Path) -> Result<Self> {
        match std::fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("{} está dañado", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error).with_context(|| format!("no se pudo leer {}", path.display())),
        }
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let temporary = path.with_extension("tmp");
        std::fs::write(&temporary, serde_json::to_vec_pretty(self)?)?;
        std::fs::rename(&temporary, path).context("no se pudieron guardar los ajustes")
    }

    pub fn validate(&self) -> Result<()> {
        if self.server.port < 1024 {
            bail!("El puerto debe ser 1024 o superior.");
        }
        if !(2048..=1_048_576).contains(&self.engine.context_size) {
            bail!("El contexto debe estar entre 2048 y 1048576 tokens.");
        }
        if self.agent.max_steps == 0 || self.agent.max_steps > 200 {
            bail!("Los pasos por objetivo deben estar entre 1 y 200.");
        }
        if self.agent.max_depth > 6 {
            bail!("La profundidad máxima es 6.");
        }
        if self.watcher.interval_minutes == 0 {
            bail!("El intervalo de revisión debe ser de al menos 1 minuto.");
        }
        if self.watcher.unanswered_hours == 0 {
            bail!("El plazo sin respuesta debe ser de al menos 1 hora.");
        }
        for (label, address) in
            [("OpenAI", &self.engine.openai_base_url), ("ntfy", &self.bridge.ntfy_url)]
        {
            let url = url::Url::parse(address).with_context(|| format!("URL de {label} no válida"))?;
            if !matches!(url.scheme(), "http" | "https") {
                bail!("La URL de {label} debe empezar por http:// o https://.");
            }
        }
        for folder in &self.agent.folders {
            let path = folder.location()?;
            if folder.write && SharedFolder::too_wide(&path) {
                bail!("«{}» es demasiado amplia para dejar que Nova la cambie. Elige una carpeta concreta.", folder.path);
            }
        }
        for server in &self.agent.mcp_servers {
            if server.name.is_empty()
                || !server.name.chars().all(|c| c.is_ascii_alphanumeric() || c == '_' || c == '-')
            {
                bail!("El nombre de un servidor MCP solo admite letras, números, «-» y «_».");
            }
            if server.command.trim().is_empty() {
                bail!("Falta el comando del servidor MCP «{}».", server.name);
            }
        }
        Ok(())
    }

    pub fn workspace(&self, data_dir: &Path) -> PathBuf {
        if self.agent.workspace.trim().is_empty() {
            data_dir.join("workspace")
        } else {
            PathBuf::from(self.agent.workspace.trim())
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid_and_old_files_still_load() {
        Settings::default().validate().unwrap();
        let partial: Settings = serde_json::from_str(r#"{"engine":{"gpu_layers":0}}"#).unwrap();
        assert_eq!(partial.engine.gpu_layers, 0);
        assert_eq!(partial.images.source, ImageSource::Auto);
        assert!(!partial.images.cloud_without_asking);
        assert_eq!(partial.engine.context_size, 16_384);
        assert_eq!(partial.computer.mode, ComputerMode::DryRun);
        assert!(!partial.agent.auto_mode, "apagado mientras el usuario no lo pida");
    }

    #[test]
    fn shared_folders_are_whole_paths_and_not_everything() {
        let check = |path: &str, write| {
            let mut settings = Settings::default();
            settings.agent.folders = vec![SharedFolder { path: path.into(), write }];
            settings.validate()
        };
        let root = if cfg!(windows) { "C:\\" } else { "/" };
        assert!(check("~/Documents/Trabajo", true).is_ok());
        assert!(check("Documents", false).is_err());
        assert!(check(root, true).is_err() && check(root, false).is_ok());
        assert!(check(&home().unwrap().display().to_string(), true).is_err());
    }

    #[test]
    fn a_damaged_file_is_an_error_not_a_reset() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("settings.json");
        std::fs::write(&path, "{").unwrap();
        assert!(Settings::load(&path).is_err());
        Settings::default().save(&path).unwrap();
        assert_eq!(Settings::load(&path).unwrap(), Settings::default());
    }
}

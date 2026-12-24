//! Secretos en el llavero del sistema: Keychain en macOS e iOS, Administrador
//! de credenciales en Windows.
//!
//! Windows limita cada credencial a 2560 bytes y los *refresh tokens* de
//! Microsoft pueden superarlos, así que los valores largos se guardan por
//! trozos.

use anyhow::{Context, Result};
use std::collections::HashMap;
use std::sync::Mutex;

const SERVICE: &str = "com.nova.brain";
/// 1200 caracteres son 2400 bytes en UTF-16, por debajo del límite de Windows.
const CHUNK_CHARS: usize = 1200;
const CHUNK_PREFIX: &str = "nova-chunks:";

trait Vault: Send + Sync {
    fn get(&self, name: &str) -> Result<Option<String>>;
    fn set(&self, name: &str, value: &str) -> Result<()>;
    fn delete(&self, name: &str) -> Result<()>;
}

#[cfg(not(target_os = "ios"))]
use keyring::{Entry, Error as KeyringError};
#[cfg(target_os = "ios")]
use keyring_core::{Entry, Error as KeyringError};

struct SystemVault;

impl SystemVault {
    #[cfg(not(target_os = "ios"))]
    fn new() -> Self {
        Self
    }

    #[cfg(target_os = "ios")]
    fn new() -> Self {
        match apple_native_keyring_store::protected::Store::new() {
            Ok(store) => keyring_core::set_default_store(store),
            Err(error) => tracing::error!(%error, "no se pudo abrir el llavero de iOS"),
        }
        Self
    }

    fn entry(&self, name: &str) -> Result<Entry> {
        Entry::new(SERVICE, name).context("el llavero del sistema no está disponible")
    }
}

impl Vault for SystemVault {
    fn get(&self, name: &str) -> Result<Option<String>> {
        match self.entry(name)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(KeyringError::NoEntry) => Ok(None),
            Err(error) => Err(error).context("no se pudo leer el llavero del sistema"),
        }
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        self.entry(name)?.set_password(value).context("no se pudo escribir en el llavero del sistema")
    }

    fn delete(&self, name: &str) -> Result<()> {
        match self.entry(name)?.delete_credential() {
            Ok(()) | Err(KeyringError::NoEntry) => Ok(()),
            Err(error) => Err(error).context("no se pudo borrar del llavero del sistema"),
        }
    }
}

/// Solo en memoria: pruebas y depuración en equipos sin llavero.
#[derive(Default)]
struct MemoryVault(Mutex<HashMap<String, String>>);

impl Vault for MemoryVault {
    fn get(&self, name: &str) -> Result<Option<String>> {
        Ok(self.0.lock().unwrap().get(name).cloned())
    }

    fn set(&self, name: &str, value: &str) -> Result<()> {
        self.0.lock().unwrap().insert(name.into(), value.into());
        Ok(())
    }

    fn delete(&self, name: &str) -> Result<()> {
        self.0.lock().unwrap().remove(name);
        Ok(())
    }
}

pub struct Secrets {
    vault: Box<dyn Vault>,
    cache: Mutex<HashMap<String, Option<String>>>,
}

impl Secrets {
    pub fn system() -> Self {
        #[cfg(debug_assertions)]
        if std::env::var_os("NOVA_MEMORY_SECRETS").is_some() {
            return Self::in_memory();
        }
        Self::with(Box::new(SystemVault::new()))
    }

    pub fn in_memory() -> Self {
        Self::with(Box::new(MemoryVault::default()))
    }

    fn with(vault: Box<dyn Vault>) -> Self {
        Self { vault, cache: Mutex::default() }
    }

    pub fn get(&self, name: &str) -> Result<Option<String>> {
        if let Some(value) = self.cache.lock().unwrap().get(name) {
            return Ok(value.clone());
        }
        let value = match self.vault.get(name)? {
            Some(head) => match head.strip_prefix(CHUNK_PREFIX) {
                Some(count) => {
                    let count: usize = count.parse().context("secreto dañado en el llavero")?;
                    let mut joined = String::new();
                    for index in 0..count {
                        joined.push_str(
                            &self
                                .vault
                                .get(&chunk_name(name, index))?
                                .context("falta una parte del secreto en el llavero")?,
                        );
                    }
                    Some(joined)
                }
                None => Some(head),
            },
            None => None,
        };
        self.cache.lock().unwrap().insert(name.into(), value.clone());
        Ok(value)
    }

    pub fn set(&self, name: &str, value: &str) -> Result<()> {
        self.delete(name)?;
        let chars: Vec<char> = value.chars().collect();
        if chars.len() <= CHUNK_CHARS {
            self.vault.set(name, value)?;
        } else {
            let chunks: Vec<String> = chars.chunks(CHUNK_CHARS).map(|chunk| chunk.iter().collect()).collect();
            for (index, chunk) in chunks.iter().enumerate() {
                self.vault.set(&chunk_name(name, index), chunk)?;
            }
            self.vault.set(name, &format!("{CHUNK_PREFIX}{}", chunks.len()))?;
        }
        self.cache.lock().unwrap().insert(name.into(), Some(value.into()));
        Ok(())
    }

    pub fn delete(&self, name: &str) -> Result<()> {
        if let Some(count) = self
            .vault
            .get(name)?
            .as_deref()
            .and_then(|head| head.strip_prefix(CHUNK_PREFIX))
            .and_then(|count| count.parse::<usize>().ok())
        {
            for index in 0..count {
                self.vault.delete(&chunk_name(name, index))?;
            }
        }
        self.vault.delete(name)?;
        self.cache.lock().unwrap().insert(name.into(), None);
        Ok(())
    }
}

fn chunk_name(name: &str, index: usize) -> String {
    format!("{name}#{index}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn long_secrets_survive_the_round_trip() {
        let secrets = Secrets::in_memory();
        let long: String = "ñabc".repeat(900);
        secrets.set("token", &long).unwrap();
        secrets.cache.lock().unwrap().clear();
        assert_eq!(secrets.get("token").unwrap().as_deref(), Some(long.as_str()));

        secrets.set("token", "corto").unwrap();
        secrets.cache.lock().unwrap().clear();
        assert_eq!(secrets.get("token").unwrap().as_deref(), Some("corto"));
        assert_eq!(secrets.vault.get(&chunk_name("token", 0)).unwrap(), None);
    }
}

//! Vincular un iPhone o un iPad con un código QR.
//!
//! El código no lleva el token: lleva una clave de un solo uso, que caduca a los
//! pocos minutos y que el móvil cambia por el token. Una foto o una captura de
//! la pantalla del ordenador no sirve después para entrar.

use crate::client::is_private;
use anyhow::{bail, Context, Result};
use std::net::SocketAddr;
use url::Url;

const PREFIX: &str = "nova://pair?";
/// Con más direcciones, el dibujo se vuelve difícil de leer.
const MAX_ADDRESSES: usize = 6;

/// Lo que va dentro del código QR.
#[derive(Clone, PartialEq, Eq)]
pub struct Invitation {
    pub name: String,
    pub code: String,
    pub addresses: Vec<SocketAddr>,
}

impl Invitation {
    pub fn link(&self) -> String {
        let mut query = url::form_urlencoded::Serializer::new(String::new());
        query.append_pair("n", &self.name).append_pair("c", &self.code);
        for address in self.addresses.iter().take(MAX_ADDRESSES) {
            query.append_pair("a", &address.to_string());
        }
        format!("{PREFIX}{}", query.finish())
    }

    /// Solo admite direcciones de una red privada. Ningún error enseña el enlace.
    pub fn parse(link: &str) -> Result<Self> {
        let foreign = "Ese código QR no es de Nova. Escanea el que sale en Ajustes, en tu ordenador.";
        let query = link.trim().strip_prefix(PREFIX).context(foreign)?;
        let mut invitation = Self { name: String::new(), code: String::new(), addresses: Vec::new() };
        for (key, value) in url::form_urlencoded::parse(query.as_bytes()) {
            match key.as_ref() {
                "n" => invitation.name = value.into_owned(),
                "c" => invitation.code = value.into_owned(),
                "a" => {
                    let address: SocketAddr = value.parse().ok().context(foreign)?;
                    if !is_private(address.ip()) {
                        bail!("Ese código QR lleva a un equipo fuera de tu red privada.");
                    }
                    invitation.addresses.push(address);
                }
                _ => {}
            }
        }
        invitation.addresses.truncate(MAX_ADDRESSES);
        if invitation.code.is_empty() || invitation.addresses.is_empty() {
            bail!(foreign);
        }
        Ok(invitation)
    }

    pub fn urls(&self) -> Result<Vec<Url>> {
        self.addresses.iter().map(|address| Ok(Url::parse(&format!("http://{address}/"))?)).collect()
    }
}

#[cfg(not(target_os = "ios"))]
pub use host::*;

#[cfg(not(target_os = "ios"))]
mod host {
    use anyhow::Result;
    use qrcode::{Color, EcLevel, QrCode};
    use serde::Serialize;
    use std::fmt::Write;
    use std::sync::Mutex;
    use std::time::Duration;
    use tokio::time::Instant;

    pub const LIFETIME: Duration = Duration::from_secs(5 * 60);

    #[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
    #[serde(rename_all = "snake_case")]
    pub enum PairingStatus {
        Waiting,
        Used,
        Expired,
    }

    #[derive(Default)]
    enum Current {
        #[default]
        None,
        Waiting {
            code: String,
            until: Instant,
        },
        Used,
    }

    /// La clave en vigor. Solo hay una: al pedir otra, la anterior deja de valer.
    #[derive(Default)]
    pub struct PairingCodes(Mutex<Current>);

    impl PairingCodes {
        pub fn issue(&self) -> String {
            let code = crate::server::new_token();
            *self.0.lock().unwrap() = Current::Waiting { code: code.clone(), until: Instant::now() + LIFETIME };
            code
        }

        pub fn redeem(&self, given: &str) -> bool {
            let mut current = self.0.lock().unwrap();
            let valid = matches!(&*current, Current::Waiting { code, until }
                if Instant::now() < *until && crate::server::same_secret(code, given));
            if valid {
                *current = Current::Used;
            }
            valid
        }

        pub fn status(&self) -> PairingStatus {
            match &*self.0.lock().unwrap() {
                Current::Waiting { until, .. } if Instant::now() < *until => PairingStatus::Waiting,
                Current::Used => PairingStatus::Used,
                _ => PairingStatus::Expired,
            }
        }

        pub fn cancel(&self) {
            *self.0.lock().unwrap() = Current::None;
        }
    }

    /// El dibujo, sin el texto que contiene.
    #[derive(Serialize)]
    pub struct QrImage {
        pub size: usize,
        /// Trazado SVG de los cuadros negros.
        pub path: String,
    }

    pub fn qr_image(text: &str) -> Result<QrImage> {
        let code = QrCode::with_error_correction_level(text, EcLevel::M)?;
        let size = code.width();
        let mut path = String::new();
        for (index, color) in code.to_colors().into_iter().enumerate() {
            if color == Color::Dark {
                write!(path, "M{} {}h1v1h-1z", index % size, index / size)?;
            }
        }
        Ok(QrImage { size, path })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn invitation() -> Invitation {
        Invitation {
            name: "Mac de Íñigo & cía".into(),
            code: "clave-1".into(),
            addresses: vec!["100.101.2.3:8787".parse().unwrap(), "192.168.1.20:8787".parse().unwrap()],
        }
    }

    #[test]
    fn links_survive_the_round_trip() {
        assert!(Invitation::parse(&invitation().link()).unwrap() == invitation());
    }

    #[test]
    fn foreign_codes_are_refused_without_showing_them() {
        for link in [
            "https://example.com",
            "nova://alert/1",
            "nova://pair?c=secreta",
            "nova://pair?a=192.168.1.2:8787",
            "nova://pair?c=secreta&a=8.8.8.8:80",
            "nova://pair?c=secreta&a=example.com:80",
        ] {
            let error = format!("{:#}", Invitation::parse(link).err().unwrap());
            assert!(!error.contains("secreta") && !error.contains("example"), "{error}");
        }
    }

    #[cfg(not(target_os = "ios"))]
    #[tokio::test(start_paused = true)]
    async fn codes_work_once_and_expire() {
        let codes = PairingCodes::default();
        assert!(!codes.redeem(""));
        assert_eq!(codes.status(), PairingStatus::Expired);

        let old = codes.issue();
        let code = codes.issue();
        assert!(!codes.redeem(&old));
        assert_eq!(codes.status(), PairingStatus::Waiting);
        assert!(codes.redeem(&code));
        assert!(!codes.redeem(&code));
        assert_eq!(codes.status(), PairingStatus::Used);

        let code = codes.issue();
        tokio::time::advance(LIFETIME).await;
        assert!(!codes.redeem(&code));
        assert_eq!(codes.status(), PairingStatus::Expired);

        let code = codes.issue();
        codes.cancel();
        assert!(!codes.redeem(&code));
    }

    #[cfg(not(target_os = "ios"))]
    #[test]
    fn the_drawing_has_the_three_corners() {
        let image = qr_image(&invitation().link()).unwrap();
        let last = image.size - 1;
        for corner in ["M0 0h".into(), format!("M{last} 0h"), format!("M0 {last}h")] {
            assert!(image.path.contains(&corner));
        }
    }
}

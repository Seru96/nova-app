//! Guardar en la app Fotos del Mac, el iPhone o el iPad. Solo pide permiso para añadir: Nova no ve las demás fotos.

use anyhow::{anyhow, bail, Context, Result};
use block2::RcBlock;
use objc2_foundation::{NSData, NSString};
use objc2_photos::{
    PHAccessLevel, PHAssetCreationRequest, PHAssetResourceCreationOptions, PHAssetResourceType, PHAuthorizationStatus,
    PHPhotoLibrary,
};

/// Espera al permiso y a que Fotos termine: nunca en el hilo principal.
pub fn save(name: &str, bytes: &[u8]) -> Result<()> {
    if !matches!(permission()?, PHAuthorizationStatus::Authorized | PHAuthorizationStatus::Limited) {
        let settings = if cfg!(target_os = "ios") { "Ajustes" } else { "Ajustes del Sistema" };
        bail!("Nova no tiene permiso para guardar en Fotos. Dáselo en {settings} › Privacidad y seguridad › Fotos.");
    }
    let (name, data) = (NSString::from_str(name), NSData::with_bytes(bytes));
    let change = RcBlock::new(move || {
        // SAFETY: Fotos ejecuta este bloque dentro de `performChanges`, el único sitio donde se puede crear.
        unsafe {
            let options = PHAssetResourceCreationOptions::new();
            options.setOriginalFilename(Some(&name));
            PHAssetCreationRequest::creationRequestForAsset().addResourceWithType_data_options(
                PHAssetResourceType::Photo,
                &data,
                Some(&options),
            );
        }
    });
    // SAFETY: `change` sigue vivo hasta que la llamada termina.
    unsafe { PHPhotoLibrary::sharedPhotoLibrary().performChangesAndWait_error(RcBlock::as_ptr(&change)) }
        .map_err(|error| anyhow!("Fotos no ha guardado la imagen: {}", error.localizedDescription()))
}

/// El sistema solo pregunta la primera vez; después devuelve lo que se contestó.
fn permission() -> Result<PHAuthorizationStatus> {
    let (send, answer) = std::sync::mpsc::channel();
    let handler = RcBlock::new(move |status| {
        let _ = send.send(status);
    });
    // SAFETY: el sistema copia el bloque y lo llama una vez, desde el hilo que quiera; el canal lo admite.
    unsafe { PHPhotoLibrary::requestAuthorizationForAccessLevel_handler(PHAccessLevel::AddOnly, &handler) };
    drop(handler);
    answer.recv().context("El sistema no ha contestado al permiso de Fotos.")
}

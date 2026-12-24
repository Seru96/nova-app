//! Imágenes que Nova enseña: se leen, se enderezan y se reducen antes de
//! guardarlas. Lo que llega a la interfaz siempre lo ha escrito este módulo.

use crate::model_engine::ImageData;
use anyhow::{Context, Result};
use base64::engine::general_purpose::STANDARD;
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::io::Cursor;
use std::path::Path;

/// Tamaño de sobra para verla en pantalla sin cargar la base de datos.
const SHOWN_SIDE: u32 = 1600;
/// Con transparencia se guarda en PNG, que ocupa mucho más.
const TRANSPARENT_SIDE: u32 = 1024;
/// Lado mayor de la copia que recibe el modelo.
const MODEL_SIDE: u32 = 1024;
const MAX_SIDE: u32 = 20_000;
const MAX_MEMORY: u64 = 400 * 1024 * 1024;

#[derive(Debug)]
pub struct Picture {
    pub data_url: String,
    pub width: u32,
    pub height: u32,
    pub for_model: ImageData,
}

pub fn is_picture(path: &Path) -> bool {
    path.extension().is_some_and(|extension| {
        ["png", "jpg", "jpeg", "gif", "webp"].contains(&extension.to_string_lossy().to_lowercase().as_str())
    })
}

pub fn prepare(bytes: &[u8]) -> Result<Picture> {
    let image = decode(bytes).context("No es una imagen PNG, JPG, GIF o WebP válida, o es demasiado grande")?;
    let (width, height) = (image.width(), image.height());
    let transparent = image.color().has_alpha() && image.to_rgba8().pixels().any(|pixel| pixel[3] < 255);
    let data_url = if transparent {
        let mut png = Cursor::new(Vec::new());
        shrink(&image, TRANSPARENT_SIDE).write_to(&mut png, ImageFormat::Png)?;
        format!("data:image/png;base64,{}", STANDARD.encode(png.into_inner()))
    } else {
        format!("data:image/jpeg;base64,{}", STANDARD.encode(jpeg(&shrink(&image, SHOWN_SIDE), 86)?))
    };
    let for_model = ImageData { jpeg_base64: STANDARD.encode(jpeg(&shrink(&image, MODEL_SIDE), 80)?) };
    Ok(Picture { data_url, width, height, for_model })
}

pub fn reference(bytes: &[u8], local: bool) -> Result<(Vec<u8>, f64)> {
    let image = decode(bytes)?;
    let ratio = f64::from(image.width()) / f64::from(image.height());
    let image = if local {
        let (w, h) = edit_size(ratio);
        image.resize_exact(w, h, FilterType::Lanczos3)
    } else {
        shrink(&image, SHOWN_SIDE)
    };
    Ok((jpeg(&image, 92)?, ratio))
}

// Cuadrícula de 16 px. Redondear hacia abajo respeta el límite incluso en panorámicas.
pub fn edit_size(ratio: f64) -> (u32, u32) {
    let side = |r: f64| ((62.5 * r.sqrt()).floor() as u32).clamp(1, 3906) * 16;
    (side(ratio), side(1.0 / ratio))
}

pub(crate) fn decode(bytes: &[u8]) -> Result<DynamicImage> {
    let mut reader = ImageReader::new(Cursor::new(bytes)).with_guessed_format()?;
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SIDE);
    limits.max_image_height = Some(MAX_SIDE);
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let mut decoder = reader.into_decoder()?;
    // Las fotos del móvil llevan el giro apuntado aparte.
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);
    Ok(image)
}

fn shrink(image: &DynamicImage, side: u32) -> DynamicImage {
    if image.width().max(image.height()) <= side {
        image.clone()
    } else {
        image.resize(side, side, FilterType::Triangle)
    }
}

/// El JPEG no tiene transparencia: el fondo pasa a ser blanco.
fn jpeg(image: &DynamicImage, quality: u8) -> Result<Vec<u8>> {
    let mut flat = image.to_rgba8();
    for pixel in flat.pixels_mut() {
        let alpha = u32::from(pixel[3]);
        for channel in 0..3 {
            pixel[channel] = ((u32::from(pixel[channel]) * alpha + 255 * (255 - alpha)) / 255) as u8;
        }
        pixel[3] = 255;
    }
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, quality).encode_image(&DynamicImage::ImageRgba8(flat).to_rgb8())?;
    Ok(bytes)
}

#[cfg(test)]
pub mod testing {
    use super::*;
    use image::{Rgba, RgbaImage};

    pub fn png(width: u32, height: u32, color: [u8; 4]) -> Vec<u8> {
        let mut bytes = Cursor::new(Vec::new());
        RgbaImage::from_pixel(width, height, Rgba(color)).write_to(&mut bytes, ImageFormat::Png).unwrap();
        bytes.into_inner()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn big_pictures_are_reduced_and_transparency_survives() {
        let photo = prepare(&testing::png(3000, 1500, [200, 10, 10, 255])).unwrap();
        assert_eq!((photo.width, photo.height), (3000, 1500));
        let shown = STANDARD.decode(photo.data_url.strip_prefix("data:image/jpeg;base64,").unwrap()).unwrap();
        assert_eq!(decode(&shown).unwrap().width(), SHOWN_SIDE);

        let logo = prepare(&testing::png(20, 20, [0, 0, 0, 0])).unwrap();
        assert!(logo.data_url.starts_with("data:image/png;base64,"));
        let seen = decode(&STANDARD.decode(logo.for_model.jpeg_base64).unwrap()).unwrap().to_rgb8();
        assert!(seen.get_pixel(5, 5)[0] > 250, "el modelo la ve sobre blanco");
    }

    #[test]
    fn anything_else_is_rejected() {
        assert!(prepare(b"<html>no soy una imagen</html>").is_err());
        assert!(prepare(b"").is_err());
        assert!(is_picture(Path::new("a/FOTO.JPG")) && !is_picture(Path::new("a/foto.pdf")));
    }
}

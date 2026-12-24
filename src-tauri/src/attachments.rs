//! Imágenes que el usuario adjunta en el chat.

use crate::protocol::{new_id, MessageImage};
use anyhow::{bail, Context, Result};
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageFormat, ImageReader, Limits, Rgb, RgbImage};
use std::io::Cursor;

pub const MAX_IMAGES: usize = 6;
/// Lado mayor y píxeles que recibe el modelo. La app ya las envía así; se
/// repite aquí porque a la API puede llamar cualquier otro cliente.
const MAX_SIDE: u32 = 1568;
const MAX_PIXELS: f64 = 1_500_000.0;
/// Lo que ocupa como mucho una imagen de ese tamaño en el contexto.
pub const IMAGE_TOKENS: usize = 1_600;
/// Una imagen pequeña comprimida puede ocupar gigas al abrirla.
const MAX_SOURCE_SIDE: u32 = 12_000;
const MAX_MEMORY: u64 = 400_000_000;

pub struct Attachment {
    pub info: MessageImage,
    pub jpeg: Vec<u8>,
}

/// Comprueba las imágenes recibidas en base64 y las deja listas para el modelo.
pub fn read(images: &[String]) -> Result<Vec<Attachment>> {
    if images.len() > MAX_IMAGES {
        bail!("Se pueden adjuntar hasta {MAX_IMAGES} imágenes por mensaje.");
    }
    images.iter().map(|image| prepare(image)).collect()
}

fn prepare(encoded: &str) -> Result<Attachment> {
    let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).context("La imagen ha llegado dañada.")?;
    let mut reader = ImageReader::new(Cursor::new(&bytes)).with_guessed_format()?;
    let Some(format @ (ImageFormat::Jpeg | ImageFormat::Png)) = reader.format() else {
        bail!("Solo se admiten imágenes JPG o PNG.");
    };
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_SOURCE_SIDE);
    limits.max_image_height = Some(MAX_SOURCE_SIDE);
    limits.max_alloc = Some(MAX_MEMORY);
    reader.limits(limits);
    let image = reader.decode().context("No se ha podido abrir la imagen.")?;

    let (width, height) = target_size(image.width(), image.height());
    if format == ImageFormat::Jpeg && (width, height) == (image.width(), image.height()) {
        return Ok(Attachment { info: MessageImage { id: new_id(), width, height }, jpeg: bytes });
    }
    let image = if (width, height) == (image.width(), image.height()) {
        image
    } else {
        image.resize_exact(width, height, FilterType::Triangle)
    };
    let mut jpeg = Vec::new();
    JpegEncoder::new_with_quality(&mut jpeg, 85).encode_image(&on_white(&image))?;
    Ok(Attachment { info: MessageImage { id: new_id(), width, height }, jpeg })
}

fn target_size(width: u32, height: u32) -> (u32, u32) {
    let (w, h) = (f64::from(width), f64::from(height));
    let scale = (f64::from(MAX_SIDE) / w.max(h)).min((MAX_PIXELS / (w * h)).sqrt()).min(1.0);
    // Hacia abajo, para que una imagen ya reducida no se vuelva a reducir.
    (((w * scale) as u32).max(1), ((h * scale) as u32).max(1))
}

/// JPEG no tiene transparencia: sin fondo, un esquema en negro sobre
/// transparente saldría negro sobre negro.
fn on_white(image: &DynamicImage) -> RgbImage {
    let source = image.to_rgba8();
    RgbImage::from_fn(source.width(), source.height(), |x, y| {
        let [r, g, b, alpha] = source.get_pixel(x, y).0;
        let mix = |value: u8| ((u32::from(value) * u32::from(alpha) + 255 * (255 - u32::from(alpha))) / 255) as u8;
        Rgb([mix(r), mix(g), mix(b)])
    })
}

#[cfg(test)]
pub mod testing {
    use super::*;

    /// PNG de un solo color, en base64.
    pub fn png(width: u32, height: u32, color: [u8; 4]) -> String {
        let mut bytes = Cursor::new(Vec::new());
        image::RgbaImage::from_pixel(width, height, image::Rgba(color)).write_to(&mut bytes, ImageFormat::Png).unwrap();
        base64::engine::general_purpose::STANDARD.encode(bytes.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::testing::png;
    use super::*;

    #[test]
    fn large_images_are_reduced_and_small_ones_kept() {
        let images = read(&[png(4000, 1000, [255, 0, 0, 255]), png(30, 20, [255, 0, 0, 255])]).unwrap();
        assert_eq!((images[0].info.width, images[0].info.height), (1568, 392));
        assert_eq!((images[1].info.width, images[1].info.height), (30, 20));
        let opened = image::load_from_memory(&images[0].jpeg).unwrap();
        assert_eq!((opened.width(), opened.height()), (1568, 392));
        let (width, height) = target_size(3000, 3000);
        assert!(f64::from(width * height) <= MAX_PIXELS);
        assert_eq!(target_size(width, height), (width, height));
    }

    #[test]
    fn a_ready_jpeg_is_not_compressed_again() {
        let first = read(&[png(64, 64, [0, 0, 255, 255])]).unwrap().remove(0);
        let again = read(&[base64::engine::general_purpose::STANDARD.encode(&first.jpeg)]).unwrap().remove(0);
        assert_eq!(first.jpeg, again.jpeg);
    }

    #[test]
    fn transparency_becomes_white() {
        let image = read(&[png(16, 16, [0, 0, 0, 0])]).unwrap().remove(0);
        assert!(image::load_from_memory(&image.jpeg).unwrap().to_rgb8().get_pixel(8, 8)[0] > 250);
    }

    #[test]
    fn anything_else_is_rejected() {
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        assert!(read(&["%%%".into()]).is_err());
        assert!(read(&[encode(b"<svg/>")]).is_err());
        assert!(read(&[encode(b"\xff\xd8\xff\xe0 cortada")]).is_err());
        assert!(read(&vec![png(1, 1, [0, 0, 0, 255]); MAX_IMAGES + 1]).is_err());
    }
}

//! Imágenes y archivos que el usuario adjunta en el chat.

use crate::protocol::{new_id, FileUpload, MessageFile, MessageImage};
use anyhow::{bail, Context, Result};
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits, Rgb, RgbImage};
use std::io::Cursor;
use std::path::{Path, PathBuf};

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

pub const MAX_FILES: usize = 6;
/// Entre todos los archivos de un mensaje.
const MAX_FILES_BYTES: usize = 20_000_000;

pub struct FileAttachment {
    pub info: MessageFile,
    /// Lo que lee el modelo.
    pub text: String,
    pub data: Vec<u8>,
}

#[derive(Default)]
pub struct Attachments {
    pub images: Vec<Attachment>,
    pub files: Vec<FileAttachment>,
}

impl Attachments {
    /// Comprueba lo recibido y lo deja listo para el modelo.
    pub async fn read(images: Vec<String>, files: Vec<FileUpload>) -> Result<Self> {
        if images.len() > MAX_IMAGES {
            bail!("Se pueden adjuntar hasta {MAX_IMAGES} imágenes por mensaje.");
        }
        if files.len() > MAX_FILES {
            bail!("Se pueden adjuntar hasta {MAX_FILES} archivos por mensaje.");
        }
        // Reducir fotos ocupa el procesador un rato: fuera de las tareas de red.
        let images = tokio::task::spawn_blocking(move || images.iter().map(|image| prepare(image)).collect::<Result<_>>())
            .await
            .context("No se ha podido abrir la imagen.")??;
        let mut read = Vec::new();
        let mut total = 0;
        for file in files {
            let data = base64::engine::general_purpose::STANDARD
                .decode(&file.base64)
                .with_context(|| format!("«{}» ha llegado dañado.", file.name))?;
            total += data.len();
            if total > MAX_FILES_BYTES {
                bail!("Los archivos de un mensaje pueden ocupar hasta {} MB en total.", MAX_FILES_BYTES / 1_000_000);
            }
            read.push(open(&file.name, data).await?);
        }
        Ok(Self { images, files: read })
    }

    pub fn is_empty(&self) -> bool {
        self.images.is_empty() && self.files.is_empty()
    }

    pub fn images_info(&self) -> Vec<MessageImage> {
        self.images.iter().map(|image| image.info.clone()).collect()
    }

    pub fn files_info(&self) -> Vec<MessageFile> {
        self.files.iter().map(|file| file.info.clone()).collect()
    }

    /// Título para una conversación que empieza sin texto.
    pub fn title(&self, text: &str) -> String {
        match self.files.first() {
            _ if !text.is_empty() => text.into(),
            Some(file) => file.info.name.clone(),
            None => "Imagen".into(),
        }
    }
}

async fn open(name: &str, data: Vec<u8>) -> Result<FileAttachment> {
    let name = safe_name(name);
    let text = match crate::documents::read_bytes(&name, data.clone()).await {
        Some(text) => text.with_context(|| format!("No se puede leer «{name}»"))?,
        None => match Path::new(&name).extension().and_then(|extension| extension.to_str()) {
            Some("doc" | "xls" | "DOC" | "XLS") => {
                bail!("«{name}» es de una versión antigua de Office. Guárdalo como .docx o .xlsx y vuelve a adjuntarlo.")
            }
            _ => decode_text(&data).with_context(|| {
                format!("Nova no sabe leer «{name}». Admite PDF, Word, Excel, CSV, texto, código e imágenes.")
            })?,
        },
    };
    if text.trim().is_empty() {
        bail!("«{name}» no contiene texto.");
    }
    Ok(FileAttachment { info: MessageFile { id: new_id(), name, size: data.len() as u64 }, text, data })
}

/// Solo el nombre, válido en cualquier sistema: acaba siendo un archivo.
fn safe_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let clean: String = last
        .chars()
        .map(|character| if character.is_control() || r#":*?"<>|"#.contains(character) { '-' } else { character })
        .collect();
    let clean = clean.trim().trim_matches('.');
    // Si es muy largo se conserva el final, que lleva la extensión.
    let extra = clean.chars().count().saturating_sub(100);
    let short: String = clean.chars().skip(extra).collect();
    if short.is_empty() { "archivo".into() } else { short }
}

/// `None` si no es texto. Entiende UTF-8, UTF-16 y el CSV que guarda Excel en Windows.
fn decode_text(data: &[u8]) -> Option<String> {
    let text = match encoding_rs::Encoding::for_bom(data) {
        Some((encoding, _)) => encoding.decode(data).0,
        None if data.contains(&0) => return None,
        None => match std::str::from_utf8(data) {
            Ok(text) => text.into(),
            Err(_) => encoding_rs::WINDOWS_1252.decode(data).0,
        },
    };
    let strange = text.chars().filter(|c| (c.is_control() && !"\n\r\t\x0c".contains(*c)) || *c == '\u{fffd}').count();
    (strange * 100 <= text.chars().count()).then(|| text.into_owned())
}

/// Copia un adjunto en la carpeta de trabajo. Si ya está, se respeta: el agente
/// puede haberlo modificado.
pub async fn place(folder: &Path, file: &MessageFile, data: &[u8]) -> Result<PathBuf> {
    let folder = folder.join(file.id.get(..8).unwrap_or(&file.id));
    let path = folder.join(&file.name);
    if !tokio::fs::try_exists(&path).await? {
        tokio::fs::create_dir_all(&folder).await?;
        tokio::fs::write(&path, data).await.with_context(|| format!("no se pudo guardar «{}»", file.name))?;
    }
    Ok(path)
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
    let mut decoder = reader.into_decoder().context("No se ha podido abrir la imagen.")?;
    let orientation = decoder.orientation()?;
    let mut image = DynamicImage::from_decoder(decoder)?;
    image.apply_orientation(orientation);

    let (width, height) = target_size(image.width(), image.height());
    if format == ImageFormat::Jpeg
        && orientation == image::metadata::Orientation::NoTransforms
        && (width, height) == (image.width(), image.height())
    {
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

    fn read(images: &[String]) -> Result<Vec<Attachment>> {
        images.iter().map(|image| prepare(image)).collect()
    }

    #[test]
    fn text_is_recognised_in_its_usual_encodings() {
        assert_eq!(decode_text("año".as_bytes()).unwrap(), "año");
        assert_eq!(decode_text(b"a\xf1o;5 \x80").unwrap(), "año;5 €");
        assert_eq!(decode_text(b"\xff\xfeh\0i\0").unwrap(), "hi");
        assert!(decode_text(b"\x7fELF\x02\0\0").is_none());
        assert!(decode_text(&(1..=31).collect::<Vec<u8>>()).is_none());
    }

    #[test]
    fn names_cannot_leave_their_folder() {
        assert_eq!(safe_name("../../etc/passwd"), "passwd");
        assert_eq!(safe_name(r"C:\Users\ana\informe: final.pdf"), "informe- final.pdf");
        assert_eq!(safe_name(".."), "archivo");
        assert!(safe_name(&format!("{}.pdf", "a".repeat(300))).ends_with("a.pdf"));
    }

    #[tokio::test]
    async fn word_files_arrive_as_text() {
        use std::io::Write;
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let xml = "<w:document xmlns:w=\"http://schemas.openxmlformats.org/wordprocessingml/2006/main\"><w:body><w:p>\
                 <w:r><w:t>Entrega el 3 de enero</w:t></w:r></w:p></w:body></w:document>";
        archive.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        archive.write_all(xml.as_bytes()).unwrap();
        let data = archive.finish().unwrap().into_inner();
        let file = FileUpload {
            name: "Contrato.DOCX".into(),
            base64: base64::engine::general_purpose::STANDARD.encode(&data),
        };
        let read = Attachments::read(Vec::new(), vec![file]).await.unwrap();
        assert!(read.files[0].text.contains("Entrega el 3 de enero"));
        assert_eq!(read.files[0].data, data);
    }

    #[tokio::test]
    async fn unreadable_files_explain_why() {
        let upload = |name: &str, data: &[u8]| {
            vec![FileUpload { name: name.into(), base64: base64::engine::general_purpose::STANDARD.encode(data) }]
        };
        for (name, data, reason) in [
            ("foto.zip", &b"PK\x03\x04\0\0"[..], "no sabe leer"),
            ("viejo.doc", b"\xd0\xcf\0", ".docx"),
            ("vacio.txt", b" \n", "no contiene texto"),
        ] {
            let error = Attachments::read(Vec::new(), upload(name, data)).await.err().unwrap();
            assert!(format!("{error:#}").contains(reason), "{error:#}");
        }
        let many = (0..=MAX_FILES).flat_map(|_| upload("a.txt", b"a")).collect();
        assert!(Attachments::read(Vec::new(), many).await.is_err());
    }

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
    fn anything_else_is_not_an_image() {
        let encode = |bytes: &[u8]| base64::engine::general_purpose::STANDARD.encode(bytes);
        assert!(read(&["%%%".into()]).is_err());
        assert!(read(&[encode(b"<svg/>")]).is_err());
        assert!(read(&[encode(b"\xff\xd8\xff\xe0 cortada")]).is_err());
    }
}

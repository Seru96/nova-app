//! Captura de pantalla bajo demanda, reducida y con detección de cambios.

use crate::model_engine::ImageData;
use anyhow::{Context, Result};
use base64::Engine;
use image::codecs::jpeg::JpegEncoder;
use image::imageops::FilterType;
use image::{DynamicImage, GrayImage, Rgba, RgbaImage};

/// Píxeles de la imagen que recibe el modelo. Son 1024 fichas de 32×32, el
/// mínimo con el que los modelos Qwen-VL localizan bien lo que ven. Se limita el
/// área y no el lado para que una pantalla panorámica no pierda detalle.
const MODEL_PIXELS: u32 = 1024 * 32 * 32;
/// Lado mayor de la miniatura que se manda al móvil.
const PREVIEW_SIDE: u32 = 640;
/// La huella para comparar capturas es una rejilla de grises.
const GRID: (u32, u32) = (96, 54);
/// Diferencia media de gris a partir de la cual una celda ha cambiado.
const CELL_CHANGE: u8 = 10;

/// Zona de la pantalla en las unidades que usa el ratón.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Area {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
}

impl Area {
    /// Punto de la rejilla 0–1000 a coordenadas del ratón.
    pub fn to_screen(self, x: i32, y: i32) -> (i32, i32) {
        let scale = |value: i32, size: u32| {
            let size = f64::from(size);
            (f64::from(value.clamp(0, 1000)) / 1000.0 * size).floor().min(size - 1.0).max(0.0) as i32
        };
        (self.x + scale(x, self.width), self.y + scale(y, self.height))
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        x >= self.x
            && y >= self.y
            && x < self.x + self.width as i32
            && y < self.y + self.height as i32
    }
}

/// Parte de la pantalla que se enseña ampliada, en la rejilla 0–1000.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    left: i32,
    top: i32,
}

impl View {
    /// Un cuarto del ancho y del alto: cabe el error de quien apunta de lejos.
    const SIDE: i32 = 250;

    pub fn around(x: i32, y: i32) -> Self {
        let start = |value: i32| (value.clamp(0, 1000) - Self::SIDE / 2).clamp(0, 1000 - Self::SIDE);
        Self { left: start(x), top: start(y) }
    }

    pub fn contains(self, x: i32, y: i32) -> bool {
        (self.left..=self.left + Self::SIDE).contains(&x.clamp(0, 1000))
            && (self.top..=self.top + Self::SIDE).contains(&y.clamp(0, 1000))
    }

    /// Punto de la imagen ampliada a la rejilla de la pantalla completa.
    pub fn to_full(self, x: i32, y: i32) -> (i32, i32) {
        let scale = |value: i32| (value.clamp(0, 1000) * Self::SIDE + 500) / 1000;
        (self.left + scale(x), self.top + scale(y))
    }
}

pub struct Frame {
    pub area: Area,
    pub image: RgbaImage,
    /// Título de la ventana activa, si se puede saber.
    pub focused: Option<String>,
    pub monitors: usize,
}

/// De dónde salen las capturas. En las pruebas, de una lista.
pub trait ScreenSource: Send + Sync {
    /// `monitor` empieza en 1; sin él se usa la pantalla principal.
    fn capture(&self, monitor: Option<usize>, hide_password_managers: bool) -> Result<Frame>;
}

pub struct Screen;

const PASSWORD_MANAGERS: &[&str] = &[
    "1password", "bitwarden", "keepass", "keeper password", "lastpass", "dashlane", "proton pass", "nordpass",
    "enpass", "keychain access", "acceso a llaveros", "contraseñas", "passwords", "credential manager",
];

impl ScreenSource for Screen {
    fn capture(&self, monitor: Option<usize>, hide_password_managers: bool) -> Result<Frame> {
        let monitors = xcap::Monitor::all().context("no se pudieron consultar las pantallas")?;
        let count = monitors.len();
        let chosen = match monitor {
            Some(number) => monitors
                .into_iter()
                .nth(number.saturating_sub(1))
                .with_context(|| format!("no existe la pantalla {number}: hay {count}"))?,
            None => {
                let primary = monitors.iter().position(|m| m.is_primary().unwrap_or(false)).unwrap_or(0);
                monitors.into_iter().nth(primary).context("no hay ninguna pantalla")?
            }
        };
        let area =
            Area { x: chosen.x()?, y: chosen.y()?, width: chosen.width()?, height: chosen.height()? };
        let mut image = chosen.capture_image().context("no se pudo capturar la pantalla")?;

        let mut focused = None;
        // Sin lista de ventanas la captura sigue sirviendo.
        for window in xcap::Window::all().unwrap_or_default() {
            let (app, title) = (window.app_name().unwrap_or_default(), window.title().unwrap_or_default());
            if window.is_focused().unwrap_or(false) && !is_password_manager(&app) && !is_password_manager(&title) {
                focused = Some(if title.is_empty() { app.clone() } else { format!("{app} — {title}") });
            }
            if hide_password_managers
                && !window.is_minimized().unwrap_or(false)
                && (is_password_manager(&app) || is_password_manager(&title))
            {
                if let (Ok(x), Ok(y), Ok(width), Ok(height)) = (window.x(), window.y(), window.width(), window.height())
                {
                    black_out(&mut image, area, Area { x, y, width, height });
                }
            }
        }
        Ok(Frame { area, image, focused, monitors: count })
    }
}

pub(super) fn is_password_manager(app: &str) -> bool {
    let app = app.to_lowercase();
    PASSWORD_MANAGERS.iter().any(|name| app.contains(name))
}

/// Tapa una ventana. La imagen puede tener más píxeles que puntos (Retina).
fn black_out(image: &mut RgbaImage, screen: Area, window: Area) {
    let scale_x = f64::from(image.width()) / f64::from(screen.width.max(1));
    let scale_y = f64::from(image.height()) / f64::from(screen.height.max(1));
    let limit = |value: f64, max: u32| value.clamp(0.0, f64::from(max)) as u32;
    let left = limit(f64::from(window.x - screen.x) * scale_x, image.width());
    let top = limit(f64::from(window.y - screen.y) * scale_y, image.height());
    let right = limit((f64::from(window.x - screen.x) + f64::from(window.width)) * scale_x, image.width());
    let bottom = limit((f64::from(window.y - screen.y) + f64::from(window.height)) * scale_y, image.height());
    for y in top..bottom {
        for x in left..right {
            image.put_pixel(x, y, Rgba([0, 0, 0, 255]));
        }
    }
}

fn jpeg(image: &RgbaImage, side: u32, quality: u8) -> Result<String> {
    let longest = image.width().max(image.height()).max(1);
    jpeg_scaled(image, (f64::from(side) / f64::from(longest)).min(1.0), quality)
}

/// Cambia el tamaño de la imagen por `scale`.
fn jpeg_scaled(image: &RgbaImage, scale: f64, quality: u8) -> Result<String> {
    let rgb = if scale != 1.0 {
        let size = |value: u32| ((f64::from(value) * scale).round() as u32).max(1);
        // `Triangle` conserva legible el texto pequeño al reducir.
        let small = image::imageops::resize(image, size(image.width()), size(image.height()), FilterType::Triangle);
        DynamicImage::ImageRgba8(small).to_rgb8()
    } else {
        DynamicImage::ImageRgba8(image.clone()).to_rgb8()
    };
    let mut bytes = Vec::new();
    JpegEncoder::new_with_quality(&mut bytes, quality).encode_image(&rgb)?;
    Ok(base64::engine::general_purpose::STANDARD.encode(bytes))
}

fn model_scale(image: &RgbaImage) -> f64 {
    let pixels = f64::from(image.width()) * f64::from(image.height());
    (f64::from(MODEL_PIXELS) / pixels.max(1.0)).sqrt()
}

impl Frame {
    pub fn for_model(&self) -> Result<ImageData> {
        Ok(ImageData { jpeg_base64: jpeg_scaled(&self.image, model_scale(&self.image).min(1.0), 80)? })
    }

    /// La zona, ampliada hasta el tamaño con el que el modelo ve bien.
    pub fn zoomed(&self, view: View) -> Result<ImageData> {
        let crop = self.crop(view);
        Ok(ImageData { jpeg_base64: jpeg_scaled(&crop, model_scale(&crop), 80)? })
    }

    fn crop(&self, view: View) -> RgbaImage {
        let part = |start: i32, size: u32| (f64::from(start) / 1000.0 * f64::from(size)).round() as u32;
        let (width, height) = self.image.dimensions();
        let (w, h) = (part(View::SIDE, width).max(1), part(View::SIDE, height).max(1));
        image::imageops::crop_imm(&self.image, part(view.left, width), part(view.top, height), w, h).to_image()
    }

    pub fn preview(&self) -> Result<String> {
        jpeg(&self.image, PREVIEW_SIDE, 60)
    }

    pub fn fingerprint(&self) -> GrayImage {
        fingerprint(&self.image)
    }

    pub fn fingerprint_of(&self, view: View) -> GrayImage {
        fingerprint(&self.crop(view))
    }
}

fn fingerprint(image: &RgbaImage) -> GrayImage {
    DynamicImage::ImageRgba8(image::imageops::thumbnail(image, GRID.0, GRID.1)).to_luma8()
}

/// Fracción de la pantalla que ha cambiado, de 0 a 1.
pub fn difference(before: &GrayImage, after: &GrayImage) -> f64 {
    if before.dimensions() != after.dimensions() {
        return 1.0;
    }
    let changed = before.pixels().zip(after.pixels()).filter(|(a, b)| a[0].abs_diff(b[0]) > CELL_CHANGE).count();
    changed as f64 / f64::from(GRID.0 * GRID.1)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn frame(color: u8) -> Frame {
        Frame {
            area: Area { x: 0, y: 0, width: 1920, height: 1080 },
            image: RgbaImage::from_pixel(1920, 1080, Rgba([color, color, color, 255])),
            focused: None,
            monitors: 1,
        }
    }

    #[test]
    fn the_grid_maps_to_any_monitor() {
        let right = Area { x: 1920, y: -200, width: 2560, height: 1440 };
        assert_eq!(right.to_screen(0, 0), (1920, -200));
        assert_eq!(right.to_screen(500, 500), (3200, 520));
        assert_eq!(right.to_screen(1000, 1200), (4479, 1239));
        assert!(right.contains(4479, 1239) && !right.contains(4480, 0));
    }

    #[test]
    fn a_zoomed_point_goes_back_to_the_screen() {
        assert_eq!(View::around(400, 990).to_full(0, 1000), (275, 1000));
        assert_eq!(View::around(400, 990).to_full(500, 932), (400, 983));
        assert_eq!(View::around(-5, 2000), View { left: 0, top: 750 });
        let encoded = frame(10).zoomed(View::around(1000, 1000)).unwrap().jpeg_base64;
        let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
        assert_eq!(image::load_from_memory(&bytes).unwrap().width(), 1365);
    }

    #[test]
    fn small_changes_are_measured() {
        let before = frame(200);
        let mut after = frame(200);
        assert_eq!(difference(&before.fingerprint(), &after.fingerprint()), 0.0);
        for y in 0..108 {
            for x in 0..192 {
                after.image.put_pixel(x, y, Rgba([0, 0, 0, 255]));
            }
        }
        let change = difference(&before.fingerprint(), &after.fingerprint());
        assert!((0.005..0.03).contains(&change), "{change}");
    }

    #[test]
    fn password_managers_are_covered_on_retina_too() {
        let mut image = RgbaImage::from_pixel(200, 100, Rgba([255, 255, 255, 255]));
        let screen = Area { x: 100, y: 0, width: 100, height: 50 };
        black_out(&mut image, screen, Area { x: 90, y: 10, width: 30, height: 500 });
        assert_eq!(image.get_pixel(39, 20)[0], 0);
        assert_eq!(image.get_pixel(40, 20)[0], 255);
        assert_eq!(image.get_pixel(0, 19)[0], 255);
        assert!(is_password_manager("KeePassXC") && !is_password_manager("Safari"));
    }

    #[test]
    fn images_for_the_model_are_reduced() {
        let size = |frame: Frame| {
            let encoded = frame.for_model().unwrap().jpeg_base64;
            let bytes = base64::engine::general_purpose::STANDARD.decode(encoded).unwrap();
            let image = image::load_from_memory(&bytes).unwrap();
            (image.width(), image.height())
        };
        assert_eq!(size(frame(10)), (1365, 768));
        let wide = RgbaImage::from_pixel(3440, 1440, Rgba([9, 9, 9, 255]));
        assert_eq!(size(Frame { image: wide, ..frame(10) }), (1583, 663));
        let small = RgbaImage::from_pixel(800, 600, Rgba([9, 9, 9, 255]));
        assert_eq!(size(Frame { image: small, ..frame(10) }), (800, 600));
    }
}

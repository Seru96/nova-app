//! Crear una imagen con stable-diffusion.cpp dentro de la propia app.

use std::ffi::{c_char, c_int, c_void, CStr, CString};
use std::path::Path;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

#[repr(C)]
struct Opaque {
    _private: [u8; 0],
}

#[repr(C)]
struct RawProgress {
    stage: *const c_char,
    detail: *const c_char,
    unit: *const c_char,
    completed: i64,
    total: i64,
    stage_data: *const c_void,
}

type OnProgress = unsafe extern "C" fn(*const RawProgress, *mut c_void);
type OnLog = unsafe extern "C" fn(c_int, *const c_char, *mut c_void);

extern "C" {
    fn sd_get_last_error() -> *const c_char;
    fn sd_ctx_opt_create() -> *mut Opaque;
    fn sd_img_gen_opt_create() -> *mut Opaque;
    fn sd_opt_free(options: *mut Opaque);
    fn sd_opt_set_bool(options: *mut Opaque, key: *const c_char, value: bool) -> c_int;
    fn sd_opt_set_int(options: *mut Opaque, key: *const c_char, value: i64) -> c_int;
    fn sd_opt_set_float(options: *mut Opaque, key: *const c_char, value: f64) -> c_int;
    fn sd_opt_set_string(options: *mut Opaque, key: *const c_char, value: *const c_char) -> c_int;
    fn sd_ctx_create(options: *const Opaque, context: *mut *mut Opaque) -> c_int;
    fn sd_ctx_free(context: *mut Opaque);
    fn sd_ctx_set_progress_callback(
        context: *mut Opaque,
        callback: Option<OnProgress>,
        data: *mut c_void,
        options: *const c_void,
    ) -> c_int;
    fn sd_generate_image(context: *mut Opaque, options: *const Opaque, result: *mut *mut Opaque) -> c_int;
    fn sd_cancel_generation(context: *mut Opaque, mode: c_int);
    fn sd_result_get_image_count(result: *const Opaque) -> usize;
    fn sd_result_get_image(result: *const Opaque, index: usize) -> *const Opaque;
    fn sd_result_free(result: *mut Opaque);
    fn sd_tensor_rank(tensor: *const Opaque) -> usize;
    fn sd_tensor_dim(tensor: *const Opaque, axis: usize) -> i64;
    fn sd_tensor_byte_size(tensor: *const Opaque) -> usize;
    fn sd_tensor_data(tensor: *const Opaque) -> *const c_void;
    fn sd_set_log_callback(callback: Option<OnLog>, data: *mut c_void, use_output_thread: bool);
}

const OK: c_int = 0;
const CANCELLED: c_int = 10;
const CANCEL_ALL: c_int = 0;
/// Cada cuánto se mira si hay que parar.
const WATCH: Duration = Duration::from_millis(50);

pub struct Request<'a> {
    pub diffusion: &'a Path,
    pub text: &'a Path,
    pub vae: &'a Path,
    pub prompt: &'a str,
    pub width: u32,
    pub height: u32,
    pub steps: u32,
    pub seed: u32,
}

#[derive(Debug)]
pub struct Picture {
    pub width: u32,
    pub height: u32,
    /// Tres bytes por punto.
    pub rgb: Vec<u8>,
}

#[derive(Debug)]
pub enum Error {
    /// Lo ha parado `stop`.
    Stopped,
    Failed(String),
}

struct Options(*mut Opaque);

impl Options {
    fn new(options: *mut Opaque) -> Result<Self, Error> {
        if options.is_null() {
            return Err(failure());
        }
        Ok(Self(options))
    }

    fn text(&self, key: &CStr, value: &str) -> Result<(), Error> {
        let value = CString::new(value).map_err(|_| Error::Failed("texto con un carácter nulo".into()))?;
        // SAFETY: `self.0` es válido hasta `Drop` y la biblioteca copia el texto.
        check(unsafe { sd_opt_set_string(self.0, key.as_ptr(), value.as_ptr()) })
    }

    fn path(&self, key: &CStr, value: &Path) -> Result<(), Error> {
        self.text(key, value.to_str().ok_or_else(|| Error::Failed("ruta que no es UTF-8".into()))?)
    }

    fn number(&self, key: &CStr, value: u32) -> Result<(), Error> {
        // SAFETY: como en `text`.
        check(unsafe { sd_opt_set_int(self.0, key.as_ptr(), value.into()) })
    }

    fn decimal(&self, key: &CStr, value: f64) -> Result<(), Error> {
        // SAFETY: como en `text`.
        check(unsafe { sd_opt_set_float(self.0, key.as_ptr(), value) })
    }

    fn on(&self, key: &CStr) -> Result<(), Error> {
        // SAFETY: como en `text`.
        check(unsafe { sd_opt_set_bool(self.0, key.as_ptr(), true) })
    }
}

impl Drop for Options {
    fn drop(&mut self) {
        // SAFETY: lo creó la biblioteca y nadie más lo libera.
        unsafe { sd_opt_free(self.0) }
    }
}

struct Context(*mut Opaque);

// SAFETY: solo se comparte para `sd_cancel_generation`, que admite otro hilo.
unsafe impl Sync for Context {}

impl Drop for Context {
    fn drop(&mut self) {
        // SAFETY: como en `Options`; ya no hay ninguna generación en marcha.
        unsafe { sd_ctx_free(self.0) }
    }
}

struct Outcome(*mut Opaque);

impl Drop for Outcome {
    fn drop(&mut self) {
        // SAFETY: como en `Options`.
        unsafe { sd_result_free(self.0) }
    }
}

fn failure() -> Error {
    // SAFETY: devuelve un texto propio, válido hasta la siguiente llamada, o nulo.
    let text = unsafe {
        let text = sd_get_last_error();
        if text.is_null() {
            String::new()
        } else {
            CStr::from_ptr(text).to_string_lossy().into_owned()
        }
    };
    Error::Failed(text)
}

fn check(status: c_int) -> Result<(), Error> {
    match status {
        OK => Ok(()),
        CANCELLED => Err(Error::Stopped),
        _ => Err(failure()),
    }
}

unsafe extern "C" fn silent(_: c_int, _: *const c_char, _: *mut c_void) {}

unsafe extern "C" fn on_progress<F: FnMut(u32, u32)>(progress: *const RawProgress, data: *mut c_void) {
    // SAFETY: la biblioteca presta `progress` durante la llamada; `data` es el
    // `F` de `create`, que sigue vivo y solo se usa desde este hilo.
    let (progress, report) = unsafe { (&*progress, &mut *data.cast::<F>()) };
    if progress.stage.is_null() || unsafe { CStr::from_ptr(progress.stage) } != c"sampling" {
        return;
    }
    if let (Ok(done), Ok(total)) = (progress.completed.try_into(), progress.total.try_into()) {
        report(done, total);
    }
}

/// Carga el modelo, crea la imagen y deja la memoria libre. Bloquea el hilo.
///
/// `stop` se consulta desde otro hilo; `progress` recibe los pasos hechos y el total,
/// y no puede entrar en pánico.
pub fn create<F: FnMut(u32, u32)>(
    request: &Request,
    stop: impl Fn() -> bool + Send + Sync,
    mut progress: F,
) -> Result<Picture, Error> {
    // SAFETY: `silent` no usa sus datos.
    unsafe { sd_set_log_callback(Some(silent), null_mut(), false) };

    // SAFETY: crea un objeto nuevo, que pasa a ser de `Options`.
    let model = Options::new(unsafe { sd_ctx_opt_create() })?;
    model.path(c"diffusion_model_path", request.diffusion)?;
    model.path(c"llm_path", request.text)?;
    model.path(c"vae_path", request.vae)?;
    model.on(c"diffusion_flash_attn")?;
    // Cada parte se carga cuando toca y se suelta al acabar: juntas no caben en un iPhone.
    model.on(c"run_once")?;
    model.on(c"disable_prefetch")?;

    // SAFETY: como `model`.
    let image = Options::new(unsafe { sd_img_gen_opt_create() })?;
    image.text(c"prompt", request.prompt)?;
    image.number(c"width", request.width)?;
    image.number(c"height", request.height)?;
    image.number(c"seed", request.seed)?;
    image.number(c"sample.steps", request.steps)?;
    image.text(c"sample.method", "euler")?;
    image.decimal(c"sample.guidance.txt_cfg", 1.0)?;
    image.on(c"vae_tiling.enabled")?;

    let mut context = null_mut();
    // SAFETY: las opciones son válidas y `context` recibe un objeto nuevo.
    check(unsafe { sd_ctx_create(model.0, &mut context) })?;
    let context = Context(context);
    // SAFETY: `progress` vive más que `context`, que se libera antes al salir.
    check(unsafe {
        sd_ctx_set_progress_callback(context.0, Some(on_progress::<F>), (&raw mut progress).cast(), null())
    })?;

    let finished = AtomicBool::new(false);
    let mut result = null_mut();
    let status = std::thread::scope(|scope| {
        let (context, finished) = (&context, &finished);
        let watcher = scope.spawn(move || {
            while !finished.load(Ordering::Acquire) {
                // Se repite: una petición que llega antes de empezar no cuenta.
                if stop() {
                    // SAFETY: el contexto vive hasta que termina este `scope`.
                    unsafe { sd_cancel_generation(context.0, CANCEL_ALL) };
                }
                std::thread::park_timeout(WATCH);
            }
        });
        // SAFETY: objetos válidos y una sola generación a la vez en este contexto.
        let status = unsafe { sd_generate_image(context.0, image.0, &mut result) };
        // Antes de dar paso a nada que pueda cambiar el último error.
        let status = check(status);
        finished.store(true, Ordering::Release);
        watcher.thread().unpark();
        status
    });
    let result = Outcome(result);
    status?;
    read(&result)
}

fn read(result: &Outcome) -> Result<Picture, Error> {
    // SAFETY: el resultado es válido y sus datos viven hasta que se libera, después de copiarlos.
    unsafe {
        if sd_result_get_image_count(result.0) == 0 {
            return Err(Error::Failed("no ha salido ninguna imagen".into()));
        }
        let tensor = sd_result_get_image(result.0, 0);
        if tensor.is_null() || sd_tensor_rank(tensor) != 3 || sd_tensor_dim(tensor, 0) != 3 {
            return Err(Error::Failed("la imagen no tiene el formato esperado".into()));
        }
        let (width, height) = (sd_tensor_dim(tensor, 1) as u32, sd_tensor_dim(tensor, 2) as u32);
        let size = sd_tensor_byte_size(tensor);
        let data = sd_tensor_data(tensor).cast::<u8>();
        if data.is_null() || size != width as usize * height as usize * 3 {
            return Err(Error::Failed("la imagen está incompleta".into()));
        }
        Ok(Picture { width, height, rgb: std::slice::from_raw_parts(data, size).to_vec() })
    }
}

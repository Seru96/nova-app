//! Compila stable-diffusion.cpp y esconde todo menos las funciones de `EXPORTED`.
//!
//! Lleva su propio ggml, distinto del de llama.cpp y con los mismos nombres:
//! enlazados tal cual, uno pisaría al otro. Por eso se juntan aquí en un solo
//! objeto, con los símbolos ya resueltos.

use std::path::{Path, PathBuf};
use std::process::Command;
use std::{env, fs};

const REPOSITORY: &str = "https://github.com/leejet/stable-diffusion.cpp";
/// La misma versión que el motor de imágenes del ordenador.
const COMMIT: &str = "43c763e8e1ea88b6fa50a0fa32d420c58ae027ff";

const EXPORTED: [&str; 21] = [
    "sd_cancel_generation",
    "sd_ctx_create",
    "sd_ctx_free",
    "sd_ctx_opt_create",
    "sd_ctx_set_progress_callback",
    "sd_generate_image",
    "sd_get_last_error",
    "sd_img_gen_opt_create",
    "sd_opt_free",
    "sd_opt_set_bool",
    "sd_opt_set_float",
    "sd_opt_set_int",
    "sd_opt_set_string",
    "sd_result_free",
    "sd_result_get_image",
    "sd_result_get_image_count",
    "sd_set_log_callback",
    "sd_tensor_byte_size",
    "sd_tensor_data",
    "sd_tensor_dim",
    "sd_tensor_rank",
];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-env-changed=IPHONEOS_DEPLOYMENT_TARGET");
    let ios = env::var("CARGO_CFG_TARGET_OS").unwrap() == "ios";
    let out = PathBuf::from(env::var("OUT_DIR").unwrap());
    let source = download(&out);

    let mut config = cmake::Config::new(&source);
    config
        .profile("Release")
        .build_target("stable-diffusion")
        .define("GGML_NATIVE", "OFF")
        .define("GGML_OPENMP", "OFF");
    for off in ["SD_BUILD_EXAMPLES", "SD_OPENSSL", "SD_WEBP", "SD_WEBM", "SD_BUILD_PCH", "SD_BUILD_SHARED_LIBS"] {
        config.define(off, "OFF");
    }
    if ios {
        // Los programas de la GPU van dentro de la biblioteca: la app no tiene dónde buscarlos.
        // Sin esto, un Mac con Intel lo compilaría para sí mismo.
        config.define("CMAKE_OSX_ARCHITECTURES", "arm64").define("CMAKE_SYSTEM_PROCESSOR", "arm64");
        // Las tablas sin valor inicial de ggml seguirían a la vista y se mezclarían con las de llama.cpp.
        config.cflag("-fno-common");
        config.define("SD_METAL", "ON").define("GGML_METAL_EMBED_LIBRARY", "ON").define("GGML_BLAS", "OFF");
    } else {
        // Esos símbolos no se dejan ocultar.
        config.cxxflag("-fno-gnu-unique");
    }
    let build = config.build().join("build");

    let mut archives = Vec::new();
    find_archives(&build, &mut archives);
    archives.sort();
    assert!(!archives.is_empty(), "stable-diffusion.cpp no ha dejado ninguna biblioteca");
    let object = out.join("nova_sd.o");
    if ios {
        join_apple(&archives, &object, &out);
    } else {
        join_linux(&archives, &object, &out);
    }
    let library = out.join("libnova_sd.a");
    let _ = fs::remove_file(&library);
    run(Command::new("ar").arg("crs").arg(&library).arg(&object));

    println!("cargo:rustc-link-search=native={}", out.display());
    println!("cargo:rustc-link-lib=static=nova_sd");
    if ios {
        println!("cargo:rustc-link-lib=c++");
        for framework in ["Accelerate", "Foundation", "Metal", "MetalKit"] {
            println!("cargo:rustc-link-lib=framework={framework}");
        }
    } else {
        println!("cargo:rustc-link-lib=stdc++");
    }
}

/// Git comprueba el contenido: el commit es su huella.
fn download(out: &Path) -> PathBuf {
    let (source, ready) = (out.join("source"), out.join(format!("source-{COMMIT}")));
    if ready.exists() {
        return source;
    }
    let _ = fs::remove_dir_all(&source);
    fs::create_dir_all(&source).unwrap();
    let git = |args: &[&str]| run(Command::new("git").current_dir(&source).args(args));
    git(&["init", "--quiet"]);
    git(&["fetch", "--quiet", "--depth", "1", REPOSITORY, COMMIT]);
    git(&["checkout", "--quiet", "FETCH_HEAD"]);
    git(&["submodule", "--quiet", "update", "--init", "--depth", "1", "ggml"]);
    fs::write(ready, "").unwrap();
    source
}

fn find_archives(folder: &Path, found: &mut Vec<PathBuf>) {
    for entry in fs::read_dir(folder).unwrap() {
        let path = entry.unwrap().path();
        if path.is_dir() {
            find_archives(&path, found);
        } else if path.extension().is_some_and(|extension| extension == "a") {
            found.push(path);
        }
    }
}

fn join_apple(archives: &[PathBuf], object: &Path, out: &Path) {
    let list = out.join("exported.txt");
    fs::write(&list, EXPORTED.map(|name| format!("_{name}\n")).concat()).unwrap();
    let simulator = env::var("TARGET").unwrap().ends_with("-sim");
    let (sdk, platform) = if simulator { ("iphonesimulator", "ios-simulator") } else { ("iphoneos", "ios") };
    let version = Command::new("xcrun").args(["--sdk", sdk, "--show-sdk-version"]).output().unwrap();
    let version = String::from_utf8(version.stdout).unwrap();
    let oldest = env::var("IPHONEOS_DEPLOYMENT_TARGET").unwrap_or_else(|_| "15.0".into());
    run(Command::new("xcrun")
        .args(["--sdk", sdk, "ld", "-r", "-arch", "arm64", "-platform_version", platform, &oldest, version.trim()])
        .arg("-exported_symbols_list")
        .arg(list)
        .arg("-all_load")
        .args(archives)
        .arg("-o")
        .arg(object));
}

/// En Linux solo sirve para las pruebas.
fn join_linux(archives: &[PathBuf], object: &Path, out: &Path) {
    let list = out.join("exported.txt");
    fs::write(&list, EXPORTED.join("\n")).unwrap();
    // Sin los grupos COMDAT: el enlazador final los uniría por su nombre con los de llama.cpp.
    run(Command::new("ld").args(["-r", "--force-group-allocation", "--whole-archive"]).args(archives).arg("-o").arg(object));
    let mut keep = std::ffi::OsString::from("--keep-global-symbols=");
    keep.push(list);
    run(Command::new("objcopy").arg(keep).arg(object));
}

fn run(command: &mut Command) {
    let status = command.status().unwrap_or_else(|error| panic!("{command:?}: {error}"));
    assert!(status.success(), "{command:?}: {status}");
}

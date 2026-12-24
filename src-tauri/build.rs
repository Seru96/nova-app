fn main() {
    link_clang_runtime();
    tauri_build::build()
}

/// llama.cpp usa `@available` para Metal y clang lo traduce a una función de su
/// propia biblioteca. Rust enlaza sin ella, así que hay que añadirla.
fn link_clang_runtime() {
    if std::env::var("CARGO_CFG_TARGET_OS").as_deref() != Ok("macos")
        || std::env::var_os("CARGO_FEATURE_LOCAL_LLM").is_none()
    {
        return;
    }
    let output = std::process::Command::new("xcrun")
        .args(["clang", "--print-runtime-dir"])
        .output()
        .expect("faltan las herramientas de Xcode: ejecuta xcode-select --install");
    assert!(output.status.success(), "clang no indica dónde está su biblioteca de ejecución");
    let folder = String::from_utf8(output.stdout).expect("ruta de clang no válida");
    println!("cargo:rustc-link-search=native={}", folder.trim());
    println!("cargo:rustc-link-lib=static=clang_rt.osx");
}

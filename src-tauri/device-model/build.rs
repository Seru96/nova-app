fn main() {
    // Sin órdenes para el WebView: solo lo usa el código en Rust de Nova.
    tauri_plugin::Builder::new(&[]).ios_path("ios").build();
}

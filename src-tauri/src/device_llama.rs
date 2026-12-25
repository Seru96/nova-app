//! Ensayo: llama.cpp con Metal dentro de la app de iOS.
//!
//! Comprueba que compila y enlaza, y mide en un aparato real. No tiene interfaz:
//! el motor definitivo está descrito en el encargo «modelos-en-iphone».

use anyhow::{Context, Result};
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::llama_backend::LlamaBackend;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::params::LlamaModelParams;
use llama_cpp_2::model::LlamaModel;
use llama_cpp_2::sampling::LlamaSampler;
use llama_cpp_2::list_llama_ggml_backend_devices;
use serde::Serialize;
use std::num::NonZeroU32;
use std::time::Instant;

extern "C" {
    fn os_proc_available_memory() -> usize;
}

#[derive(Serialize)]
pub struct Probe {
    devices: Vec<String>,
    room_before: usize,
    room_loaded: usize,
    room_after: usize,
    text: String,
    tokens_per_second: f64,
}

fn room() -> usize {
    // SAFETY: función de C sin argumentos, disponible desde iOS 13.
    unsafe { os_proc_available_memory() }
}

fn probe(path: &str, prompt: &str) -> Result<Probe> {
    let backend = LlamaBackend::init()?;
    let devices = list_llama_ggml_backend_devices(&backend)
        .into_iter()
        .map(|device| format!("{} {} {}", device.name, device.memory_free, device.memory_total))
        .collect();
    let room_before = room();
    let model = LlamaModel::load_from_file(&backend, path, &LlamaModelParams::default().with_n_gpu_layers(999))
        .context("no se pudo cargar el modelo")?;
    let mut context =
        model.new_context(&backend, LlamaContextParams::default().with_n_ctx(NonZeroU32::new(4096)).with_n_batch(512))?;
    let room_loaded = room();
    let tokens = model.vocab().tokenize(prompt.as_bytes(), true, true);
    let mut batch = LlamaBatch::new(512, 1);
    batch.add_sequence(&tokens, 0, false)?;
    context.decode(&mut batch)?;
    let mut sampler = LlamaSampler::greedy();
    let (mut bytes, mut position, started) = (Vec::new(), tokens.len() as i32, Instant::now());
    while position < tokens.len() as i32 + 64 {
        let token = sampler.sample(&context, -1);
        if model.vocab().is_eog(token) {
            break;
        }
        bytes.extend(model.vocab().token_to_piece(token, false, None));
        batch.clear();
        batch.add(token, position, &[0], true)?;
        position += 1;
        context.decode(&mut batch)?;
    }
    let written = f64::from(position - tokens.len() as i32);
    Ok(Probe {
        devices,
        room_before,
        room_loaded,
        room_after: room(),
        text: String::from_utf8_lossy(&bytes).into_owned(),
        tokens_per_second: written / started.elapsed().as_secs_f64(),
    })
}

#[tauri::command]
pub async fn device_llama_probe(path: String, prompt: String) -> Result<Probe, String> {
    let work = tokio::task::spawn_blocking(move || probe(&path, &prompt));
    work.await.map_err(|error| error.to_string())?.map_err(|error| format!("{error:#}"))
}

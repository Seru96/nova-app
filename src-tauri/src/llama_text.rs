//! Lo que comparten los motores de llama.cpp del ordenador y del iPhone para
//! escribir texto.

use crate::chat_template::Turn;
use crate::engine::{EngineMessage, CANCELLED};
use crate::protocol::Role;
use anyhow::{bail, Context, Result};
use llama_cpp_2::context::params::LlamaContextParams;
use llama_cpp_2::context::LlamaContext;
use llama_cpp_2::llama_batch::LlamaBatch;
use llama_cpp_2::model::{LlamaChatMessage, LlamaChatTemplate, LlamaModel};
use std::num::NonZeroU32;
use tokio_util::sync::CancellationToken;

pub const BATCH: usize = 512;

pub fn threads() -> i32 {
    // Los núcleos lógicos no aceleran la inferencia: basta con la mitad.
    let logical = std::thread::available_parallelism().map_or(4, |count| count.get());
    (logical / 2).clamp(1, 16) as i32
}

pub fn context_params(size: u32) -> LlamaContextParams {
    LlamaContextParams::default()
        .with_n_ctx(NonZeroU32::new(size))
        .with_n_batch(BATCH as u32)
        .with_n_threads(threads())
        .with_n_threads_batch(threads())
}

/// `marker` señala en el texto el sitio de cada imagen.
pub fn build_prompt(model: &LlamaModel, marker: &str, system: &str, messages: &[EngineMessage]) -> Result<String> {
    let mut turns = vec![Turn { role: "system", content: system.into() }];
    for message in messages {
        let role = if message.role == Role::Assistant { "assistant" } else { "user" };
        // El texto no puede colar marcadores: el número de imágenes no cuadraría.
        let text = message.text.replace(marker, "").replace('\0', "");
        let content = format!("{}{text}", format!("{marker}\n").repeat(message.images.len()));
        turns.push(Turn { role, content });
    }
    let known = turns
        .iter()
        .map(|turn| LlamaChatMessage::new(turn.role.into(), turn.content.clone()))
        .collect::<Result<Vec<_>, _>>()?;
    let own = model.chat_template(None).ok();
    let source = own.as_ref().and_then(|template| template.to_str().ok()).unwrap_or_default();
    // Qwen y otros modelos recientes razonan salvo que se les abra el
    // turno con el razonamiento ya cerrado.
    let mut thinks = source.contains("enable_thinking");
    let rendered = own.as_ref().and_then(|template| model.apply_chat_template(template, &known, true).ok());
    let mut prompt = match rendered {
        Some(prompt) => prompt,
        None => match crate::chat_template::render(source, &turns) {
            Ok(prompt) if !source.is_empty() => {
                // La plantilla ya ha recibido `enable_thinking`.
                thinks = false;
                prompt
            }
            outcome => {
                if let Err(error) = outcome {
                    tracing::warn!(%error, "no se pudo interpretar el formato de chat del modelo");
                }
                model.apply_chat_template(&LlamaChatTemplate::new("chatml")?, &known, true)?
            }
        },
    };
    if thinks && !prompt.trim_end().ends_with("</think>") {
        prompt.push_str("<think>\n\n</think>\n\n");
    }
    Ok(prompt)
}

pub fn evaluate_text(
    model: &LlamaModel,
    context: &mut LlamaContext<'_>,
    prompt: &str,
    cancel: &CancellationToken,
) -> Result<i32> {
    let tokens = model.vocab().tokenize(prompt.as_bytes(), true, true);
    let last = tokens.len().checked_sub(1).context("petición vacía")?;
    let mut batch = LlamaBatch::new(BATCH, 1);
    for (index, chunk) in tokens.chunks(BATCH).enumerate() {
        if cancel.is_cancelled() {
            bail!(CANCELLED);
        }
        batch.clear();
        for (offset, token) in chunk.iter().enumerate() {
            let position = index * BATCH + offset;
            batch.add(*token, position as i32, &[0], position == last)?;
        }
        context.decode(&mut batch)?;
    }
    Ok(tokens.len() as i32)
}

/// Saca de `bytes` el texto completo y deja dentro un carácter a medias.
pub fn take_utf8(bytes: &mut Vec<u8>) -> String {
    let complete = match std::str::from_utf8(bytes) {
        Ok(_) => bytes.len(),
        Err(error) if error.error_len().is_none() => error.valid_up_to(),
        Err(_) => bytes.len(),
    };
    let taken: Vec<u8> = bytes.drain(..complete).collect();
    String::from_utf8_lossy(&taken).into_owned()
}

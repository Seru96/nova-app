//! Preguntas al modelo con una respuesta de forma fija.

use crate::agent_loop::{append_user, first_json, JSON_RULES};
use crate::model_engine::{too_long, EngineMessage, GenerateRequest, Meter, ModelEngine, OutputFormat, CANCELLED};
use anyhow::{bail, Result};
use serde::de::DeserializeOwned;
use tokio_util::sync::CancellationToken;

const TRIES: usize = 3;

/// La forma de la respuesta, para la gramática del modelo local.
pub enum Shape<'a> {
    /// Sin límite de letras: llama.cpp rechaza una gramática con muchas repeticiones.
    Text,
    OneOf(Vec<&'a str>),
    List(Box<Shape<'a>>, usize, usize),
    Object(Vec<(&'a str, Shape<'a>)>),
}

impl Shape<'_> {
    fn rule(&self) -> String {
        match self {
            Shape::Text => "string ws".into(),
            Shape::OneOf(names) => {
                let names: Vec<String> = names.iter().map(|name| format!("\"\\\"{name}\\\"\"")).collect();
                format!("( {} ) ws", names.join(" | "))
            }
            Shape::List(item, least, most) => {
                let item = item.rule();
                let some = format!("{item} ( \",\" ws {item} ){{{},{}}}", least.saturating_sub(1), most.saturating_sub(1));
                if *least == 0 {
                    format!("\"[\" ws ( {some} )? \"]\" ws")
                } else {
                    format!("\"[\" ws {some} \"]\" ws")
                }
            }
            Shape::Object(fields) => {
                let fields: Vec<String> =
                    fields.iter().map(|(name, shape)| format!("\"\\\"{name}\\\"\" ws \":\" ws {}", shape.rule())).collect();
                format!("\"{{\" ws {} \"}}\" ws", fields.join(" \",\" ws "))
            }
        }
    }

    pub fn grammar(&self) -> String {
        format!("root ::= {}{JSON_RULES}", self.rule())
    }
}

pub async fn ask<T: DeserializeOwned>(
    engine: &dyn ModelEngine,
    system: String,
    question: String,
    shape: &Shape<'_>,
    meter: &Meter,
    cancel: &CancellationToken,
) -> Result<T> {
    let grammar = shape.grammar();
    let mut messages = vec![EngineMessage::user(question)];
    let mut last = String::new();
    for _ in 0..TRIES {
        let request = GenerateRequest {
            system: system.clone(),
            messages: messages.clone(),
            max_tokens: 6_000.min((engine.context_window() / 3) as u32),
            format: OutputFormat::Json { grammar: grammar.clone() },
            meter: meter.clone(),
        };
        let problem = match engine.generate(request, None, cancel.clone()).await {
            Ok(reply) => {
                let answer = reply.rsplit_once("</think>").map_or(reply.as_str(), |(_, answer)| answer);
                match first_json(answer).and_then(|value| Ok(serde_json::from_value(value)?)) {
                    Ok(value) => return Ok(value),
                    Err(error) => {
                        let problem = format!("Tu respuesta no es válida ({error}). Responde solo con el objeto JSON pedido.");
                        messages.push(EngineMessage::assistant(reply));
                        problem
                    }
                }
            }
            Err(_) if cancel.is_cancelled() => bail!(CANCELLED),
            Err(error) if too_long(&error) => "Tu respuesta era demasiado larga. Sé más breve.".into(),
            Err(error) => {
                tracing::warn!(%error, "fallo del motor");
                last = format!("{error:#}");
                continue;
            }
        };
        append_user(&mut messages, &problem);
        last = problem;
    }
    bail!("El modelo no consigue responder: {last}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn grammars_describe_the_shape() {
        let shape = Shape::Object(vec![
            ("name", Shape::Text),
            ("kinds", Shape::List(Box::new(Shape::OneOf(vec!["a", "b"])), 1, 3)),
            ("more", Shape::List(Box::new(Shape::Text), 0, 2)),
        ]);
        let grammar = shape.grammar();
        assert!(grammar.starts_with(r#"root ::= "{" ws "\"name\"" ws ":" ws string ws "," ws "\"kinds\"""#), "{grammar}");
        assert!(grammar.contains(r#"( "\"a\"" | "\"b\"" ) ws ( "," ws"#) && grammar.contains("{0,2}") && grammar.contains("{0,1}"));
    }
}

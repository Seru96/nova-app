//! Formato de conversación que cada modelo lleva en su GGUF.
//!
//! llama.cpp solo reconoce unos cuantos por su nombre. Con un formato ajeno el
//! modelo contesta, pero peor y con restos de sus etiquetas en el texto, así
//! que los demás se interpretan aquí como en Hugging Face.

use anyhow::{Context, Result};
use minijinja::syntax::SyntaxConfig;
use minijinja::{context, Environment, Error, ErrorKind, Value};

#[derive(Debug, Clone)]
pub struct Turn {
    pub role: &'static str,
    pub content: String,
}

/// La petición tal como la espera el modelo, lista para que conteste sin razonar antes.
pub fn render(template: &str, turns: &[Turn]) -> Result<String> {
    // Marca lo que se usa al entrenar; para conversar no significa nada.
    let marks = regex::Regex::new(r"(\{%[-+]?\s*)(end)?generation(\s*[-+]?%\})").context("expresión no válida")?;
    let source = marks.replace_all(template, |found: &regex::Captures| {
        let tag = if found.get(2).is_some() { "endif" } else { "if true" };
        format!("{}{tag}{}", &found[1], &found[3])
    });

    let mut environment = Environment::new();
    environment.set_syntax(SyntaxConfig::builder().trim_blocks(true).lstrip_blocks(true).build()?);
    environment.set_unknown_method_callback(minijinja_contrib::pycompat::unknown_method_callback);
    environment.add_function("raise_exception", |message: String| -> Result<String, Error> {
        Err(Error::new(ErrorKind::InvalidOperation, message))
    });
    let date = |format: String| chrono::Local::now().format(&format).to_string();
    environment.add_function("strftime_now", date);
    environment.add_template("chat", &source)?;
    let messages: Vec<Value> =
        turns.iter().map(|turn| context! { role => turn.role, content => turn.content.as_str() }).collect();
    let mut prompt = environment.get_template("chat")?.render(context! {
        messages => messages,
        add_generation_prompt => true,
        enable_thinking => false,
        reasoning_effort => "low",
        // El comienzo lo añade llama.cpp al convertir el texto en tokens.
        bos_token => "",
        eos_token => "",
    })?;
    // Aquí el destinatario forma parte de la respuesta: sin fijarlo, el modelo
    // empieza hablando consigo mismo.
    if template.contains("<|start|>assistant to=") && prompt.ends_with("<|start|>assistant") {
        prompt.push_str(" to=user<|message|>");
    }
    Ok(prompt)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn turns() -> Vec<Turn> {
        [("system", "Sé breve."), ("user", "Hola"), ("assistant", "¿Qué tal?"), ("user", "Bien")]
            .map(|(role, content)| Turn { role, content: content.into() })
            .to_vec()
    }

    #[test]
    fn python_flavoured_templates_are_rendered() {
        let template = "{{ bos_token }}{%- for message in messages %}\n    \
            {%- set role = 'model' if message.get('role') == 'assistant' else message['role'] %}\n    \
            {{- '<|turn>' + role + '\\n' + message['content'].strip() + '<turn|>\\n' }}\n\
            {%- endfor %}\n\
            {%- if add_generation_prompt %}{{- '<|turn>model\\n' }}{% endif %}";
        assert_eq!(
            render(template, &turns()).unwrap(),
            "<|turn>system\nSé breve.<turn|>\n<|turn>user\nHola<turn|>\n<|turn>model\n¿Qué tal?<turn|>\n\
             <|turn>user\nBien<turn|>\n<|turn>model\n"
        );
    }

    #[test]
    fn answers_are_addressed_to_the_user() {
        let template = "{%- for message in messages -%}\n{%- generation %}\n\
            {{- '<|start|>' + message.role + '<|message|>' + message.content + '<|eot|>' -}}\n{%- endgeneration %}\n\
            {%- endfor -%}\n{{- '<|start|>assistant' -}}{#- <|start|>assistant to=self -#}";
        let prompt = render(template, &turns()[..2]).unwrap();
        assert_eq!(
            prompt,
            "<|start|>system<|message|>Sé breve.<|eot|><|start|>user<|message|>Hola<|eot|>\
             <|start|>assistant to=user<|message|>"
        );
    }

    #[test]
    fn a_template_can_refuse_the_conversation() {
        let error = render("{{ raise_exception('sin sistema') }}", &turns()).unwrap_err();
        assert!(format!("{error:#}").contains("sin sistema"));
    }

    /// `NOVA_TEST_TEMPLATES=uno.jinja:otro.jinja cargo test real_templates -- --ignored --nocapture`
    #[test]
    #[ignore = "necesita plantillas descargadas"]
    fn real_templates_are_rendered() {
        for path in std::env::var("NOVA_TEST_TEMPLATES").expect("falta NOVA_TEST_TEMPLATES").split(':') {
            println!("{path}\n{}", render(&std::fs::read_to_string(path).unwrap(), &turns()).unwrap());
        }
    }
}

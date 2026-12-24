//! Separa en directo el texto del chat y los artefactos que escribe el modelo.
//!
//! El modelo envuelve los artefactos en
//! `<artifact kind="code" title="…" language="rust">…</artifact>`. Los
//! fragmentos llegan cortados por cualquier sitio, así que una etiqueta a
//! medias se retiene hasta saber qué es.

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Piece {
    Text(String),
    ArtifactStart { kind: String, title: String, language: Option<String> },
    ArtifactDelta(String),
    ArtifactEnd,
    /// El modelo pide pasar a trabajar con herramientas.
    Act,
}

#[derive(Clone, Copy, PartialEq)]
enum State {
    Text,
    Thinking,
    Artifact,
}

pub struct StreamParser {
    buffer: String,
    state: State,
    /// El salto de línea que sigue a la etiqueta de apertura no es contenido.
    skip_newline: bool,
    /// Tras el razonamiento oculto suelen venir líneas en blanco.
    skip_blank: bool,
}

const OPEN: &str = "<artifact";
const CLOSE: &str = "</artifact>";
const ACT: &str = "<actuar";
const THINK_OPEN: &str = "<think>";
const THINK_CLOSE: &str = "</think>";
/// Una etiqueta de apertura más larga que esto no es una etiqueta.
const MAX_TAG: usize = 600;

impl Default for StreamParser {
    fn default() -> Self {
        Self { buffer: String::new(), state: State::Text, skip_newline: false, skip_blank: false }
    }
}

impl StreamParser {
    pub fn push(&mut self, chunk: &str) -> Vec<Piece> {
        self.buffer.push_str(chunk);
        let mut pieces = Vec::new();
        while self.step(&mut pieces) {}
        pieces
    }

    /// Entrega lo retenido. Un artefacto sin cerrar se cierra aquí.
    pub fn finish(&mut self) -> Vec<Piece> {
        let mut pieces = Vec::new();
        let rest = std::mem::take(&mut self.buffer);
        match self.state {
            // La respuesta puede acabar justo antes del `>`.
            State::Text if is_act(&rest) => pieces.push(Piece::Act),
            State::Text => push_text(&mut pieces, rest),
            State::Thinking => {}
            State::Artifact => {
                if !rest.is_empty() {
                    pieces.push(Piece::ArtifactDelta(rest));
                }
                pieces.push(Piece::ArtifactEnd);
            }
        }
        self.state = State::Text;
        pieces
    }

    /// Avanza una etiqueta. Devuelve `false` cuando hacen falta más datos.
    fn step(&mut self, pieces: &mut Vec<Piece>) -> bool {
        match self.state {
            State::Text => self.step_text(pieces),
            State::Thinking => {
                if let Some(at) = self.buffer.find(THINK_CLOSE) {
                    self.buffer.drain(..at + THINK_CLOSE.len());
                    self.skip_blank = true;
                    self.state = State::Text;
                    return true;
                }
                let keep = partial_suffix(&self.buffer, THINK_CLOSE);
                self.buffer.drain(..self.buffer.len() - keep);
                false
            }
            State::Artifact => {
                if self.skip_newline && !self.buffer.is_empty() {
                    if self.buffer.starts_with('\n') {
                        self.buffer.remove(0);
                    }
                    self.skip_newline = false;
                }
                if let Some(at) = self.buffer.find(CLOSE) {
                    let content: String = self.buffer.drain(..at + CLOSE.len()).collect();
                    if at > 0 {
                        pieces.push(Piece::ArtifactDelta(content[..at].to_string()));
                    }
                    pieces.push(Piece::ArtifactEnd);
                    self.state = State::Text;
                    return true;
                }
                let keep = partial_suffix(&self.buffer, CLOSE);
                let ready: String = self.buffer.drain(..self.buffer.len() - keep).collect();
                if !ready.is_empty() {
                    pieces.push(Piece::ArtifactDelta(ready));
                }
                false
            }
        }
    }

    fn step_text(&mut self, pieces: &mut Vec<Piece>) -> bool {
        if self.skip_blank {
            let blank = self.buffer.len() - self.buffer.trim_start().len();
            self.buffer.drain(..blank);
            self.skip_blank = self.buffer.is_empty();
        }
        let artifact = self.buffer.find(OPEN);
        let thinking = self.buffer.find(THINK_OPEN);
        if let Some(at) = thinking.filter(|at| artifact.is_none_or(|other| *at < other)) {
            let before: String = self.buffer.drain(..at + THINK_OPEN.len()).collect();
            push_text(pieces, before[..at].to_string());
            self.state = State::Thinking;
            return true;
        }
        let act = self.buffer.match_indices(ACT).map(|(at, _)| at).find(|at| is_act(&self.buffer[*at..]));
        if let Some(at) = act.filter(|at| artifact.is_none_or(|other| *at < other)) {
            let before: String = self.buffer.drain(..at).collect();
            push_text(pieces, before);
            let Some(end) = self.buffer.find('>') else { return false };
            self.buffer.drain(..=end);
            pieces.push(Piece::Act);
            return true;
        }
        if let Some(at) = artifact {
            let before: String = self.buffer.drain(..at).collect();
            push_text(pieces, before);
            let follows = self.buffer[OPEN.len()..].chars().next();
            let is_tag = follows.is_none_or(|c| c.is_whitespace() || c == '>');
            match tag_end(&self.buffer) {
                Some(end) if is_tag => {
                    let tag: String = self.buffer.drain(..=end).collect();
                    pieces.push(Piece::ArtifactStart {
                        kind: attribute(&tag, "kind").unwrap_or_else(|| "document".into()),
                        title: attribute(&tag, "title").unwrap_or_else(|| "Artefacto".into()),
                        language: attribute(&tag, "language").filter(|value| !value.is_empty()),
                    });
                    self.state = State::Artifact;
                    self.skip_newline = true;
                    return true;
                }
                None if is_tag && self.buffer.len() < MAX_TAG => return false,
                _ => {
                    let literal: String = self.buffer.drain(..OPEN.len()).collect();
                    push_text(pieces, literal);
                    return true;
                }
            }
        }
        let keep = [OPEN, THINK_OPEN, ACT].map(|tag| partial_suffix(&self.buffer, tag)).into_iter().max().unwrap_or(0);
        let ready: String = self.buffer.drain(..self.buffer.len() - keep).collect();
        push_text(pieces, ready);
        false
    }
}

/// `<actuar`, `<actuar/>` o `<actuar>`, pero no `<actuario>`.
fn is_act(text: &str) -> bool {
    text.strip_prefix(ACT).is_some_and(|rest| rest.trim_start().trim_start_matches('/').chars().next().is_none_or(|c| c == '>'))
}

fn push_text(pieces: &mut Vec<Piece>, text: String) {
    if !text.is_empty() {
        pieces.push(Piece::Text(text));
    }
}

/// Bytes finales de `text` que podrían ser el principio de `tag`.
fn partial_suffix(text: &str, tag: &str) -> usize {
    (1..tag.len()).rev().find(|length| text.ends_with(&tag[..*length])).unwrap_or(0)
}

/// Posición del `>` que cierra la etiqueta, sin contar los de los atributos.
fn tag_end(text: &str) -> Option<usize> {
    let mut quoted = false;
    for (index, character) in text.char_indices() {
        match character {
            '"' => quoted = !quoted,
            '>' if !quoted => return Some(index),
            _ => {}
        }
    }
    None
}

fn attribute(tag: &str, name: &str) -> Option<String> {
    let start = tag.find(&format!(" {name}=\""))? + name.len() + 3;
    let end = tag[start..].find('"')? + start;
    Some(tag[start..end].to_string())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run(chunks: &[&str]) -> (String, Vec<(String, String)>) {
        let mut parser = StreamParser::default();
        let mut pieces: Vec<Piece> = chunks.iter().flat_map(|chunk| parser.push(chunk)).collect();
        pieces.extend(parser.finish());
        let (mut text, mut artifacts) = (String::new(), Vec::new());
        let mut open = 0;
        for piece in pieces {
            match piece {
                Piece::Text(value) => text.push_str(&value),
                Piece::ArtifactStart { title, kind, language } => {
                    open += 1;
                    artifacts.push((format!("{kind}/{title}/{}", language.unwrap_or_default()), String::new()));
                }
                Piece::ArtifactDelta(value) => artifacts.last_mut().unwrap().1.push_str(&value),
                Piece::ArtifactEnd => open -= 1,
                Piece::Act => text.push_str("[ACTUAR]"),
            }
        }
        assert_eq!(open, 0, "todo artefacto abierto se cierra");
        (text, artifacts)
    }

    const REPLY: &str = "<think>pienso <artifact></think>\nAquí va:\n<artifact kind=\"code\" title=\"a > b\" \
                         language=\"rust\">\nlet x = 1 < 2;\n</artifact>\nListo ✓";

    #[test]
    fn any_split_gives_the_same_result() {
        let whole = run(&[REPLY]);
        assert_eq!(whole.0, "Aquí va:\n\nListo ✓");
        assert_eq!(whole.1, [("code/a > b/rust".to_string(), "let x = 1 < 2;\n".to_string())]);
        let one_by_one: Vec<String> = REPLY.chars().map(String::from).collect();
        assert_eq!(run(&one_by_one.iter().map(String::as_str).collect::<Vec<_>>()), whole);
        for (at, _) in REPLY.char_indices() {
            assert_eq!(run(&[&REPLY[..at], &REPLY[at..]]), whole, "corte en {at}");
        }
    }

    #[test]
    fn text_that_only_looks_like_a_tag_is_kept() {
        assert_eq!(run(&["usa <artifactory> y a <", " b"]).0, "usa <artifactory> y a < b");
        assert_eq!(run(&["queda <art"]).0, "queda <art");
    }

    #[test]
    fn asking_to_act_is_not_text() {
        for reply in ["<actuar/>", "<actuar>", "<actuar />", "<think>a</think>\n<actuar/>", "<actuar/", "<actuar"] {
            let one_by_one: Vec<String> = reply.chars().map(String::from).collect();
            assert_eq!(run(&one_by_one.iter().map(String::as_str).collect::<Vec<_>>()).0, "[ACTUAR]", "{reply}");
            assert_eq!(run(&[reply]).0, "[ACTUAR]", "{reply}");
        }
        assert_eq!(run(&["un <actuario> y <act"]).0, "un <actuario> y <act");
        let (text, artifacts) = run(&["<artifact kind=\"code\" title=\"t\">usa <actuar/></artifact>"]);
        assert_eq!((text.as_str(), artifacts[0].1.as_str()), ("", "usa <actuar/>"));
    }

    #[test]
    fn an_unfinished_artifact_is_closed() {
        let (_, artifacts) = run(&["<artifact kind=\"html\" title=\"t\"><p>", "a</p></arti"]);
        assert_eq!(artifacts[0].1, "<p>a</p></arti");
    }
}

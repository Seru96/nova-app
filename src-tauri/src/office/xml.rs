//! Árbol XML mínimo para leer y retocar documentos de Office sin perder nada
//! de lo que contienen: lo que no se entiende se vuelve a escribir igual.

use anyhow::{bail, Context, Result};
use quick_xml::events::Event;
use quick_xml::Reader;

/// Más niveles que cualquier documento real.
const MAX_DEPTH: usize = 256;

#[derive(Debug, Clone, PartialEq)]
pub enum Node {
    Element(Element),
    /// Texto tal como está escrito, con sus entidades.
    Text(String),
    /// Declaraciones, comentarios e instrucciones, sin tocar.
    Raw(String),
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Element {
    pub name: String,
    /// Los valores conservan sus entidades.
    attributes: Vec<(String, String)>,
    pub children: Vec<Node>,
}

pub struct Document {
    before: Vec<Node>,
    pub root: Element,
}

pub fn escape(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for character in text.chars() {
        match character {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\n' | '\t' => out.push(character),
            // XML 1.0 no admite caracteres de control, ni escritos como entidad.
            control if control.is_control() || matches!(control, '\u{fffe}' | '\u{ffff}') => {}
            other => out.push(other),
        }
    }
    out
}

fn unescape(text: &str) -> String {
    match quick_xml::escape::unescape(text) {
        Ok(text) => text.into_owned(),
        Err(_) => text.to_string(),
    }
}

impl Element {
    pub fn new(name: &str) -> Self {
        Self { name: name.into(), ..Self::default() }
    }

    pub fn with(mut self, name: &str, value: impl AsRef<str>) -> Self {
        self.set(name, value);
        self
    }

    pub fn child(mut self, child: Element) -> Self {
        self.children.push(Node::Element(child));
        self
    }

    pub fn containing(mut self, text: &str) -> Self {
        self.children.push(Node::Text(escape(text)));
        self
    }

    pub fn attribute(&self, name: &str) -> Option<String> {
        self.attributes.iter().find(|(known, _)| known == name).map(|(_, value)| unescape(value))
    }

    pub fn set(&mut self, name: &str, value: impl AsRef<str>) {
        let value = escape(value.as_ref());
        match self.attributes.iter_mut().find(|(known, _)| known == name) {
            Some((_, old)) => *old = value,
            None => self.attributes.push((name.into(), value)),
        }
    }

    pub fn unset(&mut self, name: &str) {
        self.attributes.retain(|(known, _)| known != name);
    }

    pub fn elements(&self) -> impl Iterator<Item = &Element> {
        self.children.iter().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    pub fn elements_mut(&mut self) -> impl Iterator<Item = &mut Element> {
        self.children.iter_mut().filter_map(|node| match node {
            Node::Element(element) => Some(element),
            _ => None,
        })
    }

    pub fn find(&self, name: &str) -> Option<&Element> {
        self.elements().find(|element| element.name == name)
    }

    pub fn find_mut(&mut self, name: &str) -> Option<&mut Element> {
        self.elements_mut().find(|element| element.name == name)
    }

    /// Baja por una ruta de nombres.
    pub fn path(&self, names: &[&str]) -> Option<&Element> {
        names.iter().try_fold(self, |element, name| element.find(name))
    }

    /// Valor de `<hijo w:val="…"/>`, la forma habitual en Word.
    pub fn value(&self, child: &str) -> Option<String> {
        self.find(child)?.attribute("w:val")
    }

    pub fn text(&self) -> String {
        let mut out = String::new();
        for node in &self.children {
            match node {
                Node::Text(text) => out.push_str(&unescape(text)),
                Node::Element(element) => out.push_str(&element.text()),
                Node::Raw(_) => {}
            }
        }
        out
    }

    pub fn set_text(&mut self, text: &str) {
        self.children = vec![Node::Text(escape(text))];
    }

    pub fn remove(&mut self, name: &str) {
        self.children.retain(|node| !matches!(node, Node::Element(element) if element.name == name));
    }

    pub fn write(&self, out: &mut String) {
        out.push('<');
        out.push_str(&self.name);
        for (name, value) in &self.attributes {
            out.push(' ');
            out.push_str(name);
            out.push_str("=\"");
            out.push_str(value);
            out.push('"');
        }
        if self.children.is_empty() {
            out.push_str("/>");
            return;
        }
        out.push('>');
        write_all(&self.children, out);
        out.push_str("</");
        out.push_str(&self.name);
        out.push('>');
    }
}

fn write_all(nodes: &[Node], out: &mut String) {
    for node in nodes {
        match node {
            Node::Element(element) => element.write(out),
            Node::Text(text) | Node::Raw(text) => out.push_str(text),
        }
    }
}

impl Document {
    pub fn new(root: Element) -> Self {
        Self { before: vec![Node::Raw(DECLARATION.into())], root }
    }

    pub fn parse(bytes: &[u8]) -> Result<Self> {
        let bytes = bytes.strip_prefix(b"\xef\xbb\xbf").unwrap_or(bytes);
        let text = std::str::from_utf8(bytes).context("el contenido no está en UTF-8")?;
        let mut reader = Reader::from_str(text);
        reader.config_mut().expand_empty_elements = false;
        // El primero es la raíz imaginaria que recoge todo lo demás.
        let mut open = vec![Element::default()];
        loop {
            let event = reader.read_event().context("el XML está dañado")?;
            let node = match event {
                Event::Start(tag) => {
                    if open.len() > MAX_DEPTH {
                        bail!("el XML tiene demasiados niveles");
                    }
                    open.push(element(&tag)?);
                    continue;
                }
                Event::End(_) => Node::Element(open.pop().context("el XML está dañado")?),
                Event::Empty(tag) => Node::Element(element(&tag)?),
                Event::Text(text) => Node::Text(text.to_string()),
                Event::GeneralRef(name) => Node::Text(format!("&{};", &*name)),
                Event::CData(text) => Node::Text(escape(&*text)),
                Event::Decl(text) => Node::Raw(format!("<?{}?>", &*text)),
                Event::PI(text) => Node::Raw(format!("<?{}?>", &*text)),
                Event::Comment(text) => Node::Raw(format!("<!--{}-->", &*text)),
                // Office no usa DTD y podría servir para esconder algo.
                Event::DocType(_) => bail!("el XML lleva una definición de tipo no admitida"),
                Event::Eof => break,
            };
            let parent = open.last_mut().context("el XML está dañado")?;
            // «a &amp; b» llega en tres trozos: se guarda como uno.
            match (parent.children.last_mut(), node) {
                (Some(Node::Text(before)), Node::Text(more)) => before.push_str(&more),
                (_, node) => parent.children.push(node),
            }
        }
        let top = open.pop().filter(|_| open.is_empty()).context("el XML está incompleto")?;
        let mut before = Vec::new();
        for node in top.children {
            match node {
                Node::Element(root) => return Ok(Self { before, root }),
                other => before.push(other),
            }
        }
        bail!("el XML está vacío")
    }

    pub fn to_bytes(&self) -> Vec<u8> {
        let mut out = String::new();
        write_all(&self.before, &mut out);
        self.root.write(&mut out);
        out.into_bytes()
    }
}

pub const DECLARATION: &str = "<?xml version=\"1.0\" encoding=\"UTF-8\" standalone=\"yes\"?>\n";

fn element(tag: &quick_xml::events::BytesStart<'_>) -> Result<Element> {
    let mut element = Element::new(tag.name().as_ref());
    for attribute in tag.attributes().with_checks(false) {
        let attribute = attribute.context("el XML está dañado")?;
        let value = &attribute.value;
        // Podía ir entre comillas simples; al escribirlo van dobles.
        element
            .attributes
            .push((attribute.key.as_ref().into(), value.replace('"', "&quot;")));
    }
    Ok(element)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nothing_is_lost_on_the_way() {
        let xml = "<?xml version=\"1.0\"?>\n<a x=\"1 &amp; 2\"><!--n--><b/>t &lt; &#8364; <c d=\"\">é</c> </a>";
        let document = Document::parse(xml.as_bytes()).unwrap();
        assert_eq!(String::from_utf8(document.to_bytes()).unwrap(), xml);
        assert_eq!(document.root.attribute("x").unwrap(), "1 & 2");
        assert_eq!(document.root.text(), "t < € é ");
    }

    #[test]
    fn hostile_xml_is_rejected() {
        for xml in ["", "<a>", "<a></b>", "<!DOCTYPE a [<!ENTITY x \"y\">]><a/>", &"<a>".repeat(5_000)] {
            assert!(Document::parse(xml.as_bytes()).is_err(), "{}", xml.len());
        }
    }

    #[test]
    fn text_is_escaped_and_control_characters_are_dropped() {
        assert_eq!(escape("a<b>&\"\u{1}\n"), "a&lt;b&gt;&amp;&quot;\n");
    }
}

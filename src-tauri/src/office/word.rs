//! Documentos de Word: se leen como Markdown, se crean desde Markdown y se
//! retocan conservando todo lo demás.

use super::xml::Element;
use super::Package;
use anyhow::{Context, Result};
use std::collections::HashMap;

const DOCUMENT: &str = "word/document.xml";

/// Pieza principal: casi siempre `word/document.xml`, pero no por norma.
pub(super) fn main_part(package: &Package) -> Result<String> {
    let relations = package.relations("").unwrap_or_default();
    let main = relations.into_iter().find(|(_, kind, _)| kind.ends_with("/officeDocument")).map(|(_, _, target)| target);
    let name = main.unwrap_or_else(|| DOCUMENT.into());
    package.part(&name).context("No es un documento de Word válido.")?;
    Ok(name)
}

pub(super) fn neighbour(part: &str, name: &str) -> String {
    match part.rsplit_once('/') {
        Some((folder, _)) => format!("{folder}/{name}"),
        None => name.into(),
    }
}

// ---------------------------------------------------------------- Lectura ---

struct Reading {
    /// Identificador de estilo y su nombre en minúsculas, igual en todos los idiomas.
    styles: HashMap<String, String>,
    /// Lista y nivel que lleva numeración, no puntos.
    numbered: HashMap<(String, String), bool>,
    links: HashMap<String, String>,
}

/// El documento en Markdown: títulos, listas, tablas, enlaces y énfasis.
pub fn read(bytes: &[u8]) -> Result<String> {
    let package = Package::open(bytes)?;
    let part = main_part(&package)?;
    let document = package.xml(&part)?.context("No es un documento de Word válido.")?;
    let reading = Reading {
        styles: style_names(&package, &part)?,
        numbered: numbered_levels(&package, &part)?,
        links: package.relations(&part)?.into_iter().map(|(id, _, target)| (id, target)).collect(),
    };
    let body = document.root.find("w:body").context("No es un documento de Word válido.")?;
    let mut lines = Vec::new();
    reading.blocks(body, &mut lines);
    let mut text = String::new();
    let mut before = Line::Other;
    for (kind, line) in lines {
        if !text.is_empty() {
            // Los elementos de una lista van seguidos; lo demás, separado.
            text.push_str(if kind == Line::Item && before == Line::Item { "\n" } else { "\n\n" });
        }
        text.push_str(&line);
        before = kind;
    }
    Ok(text)
}

#[derive(Clone, Copy, PartialEq)]
enum Line {
    Item,
    Other,
}

fn style_names(package: &Package, part: &str) -> Result<HashMap<String, String>> {
    let Some(styles) = package.xml(&neighbour(part, "styles.xml"))? else { return Ok(HashMap::new()) };
    Ok(styles
        .root
        .elements()
        .filter(|style| style.name == "w:style")
        .filter_map(|style| Some((style.attribute("w:styleId")?, style.value("w:name")?.to_lowercase())))
        .collect())
}

fn numbered_levels(package: &Package, part: &str) -> Result<HashMap<(String, String), bool>> {
    let Some(numbering) = package.xml(&neighbour(part, "numbering.xml"))? else { return Ok(HashMap::new()) };
    let mut found = HashMap::new();
    for list in numbering.root.elements().filter(|element| element.name == "w:num") {
        let (Some(id), Some(model)) = (list.attribute("w:numId"), list.value("w:abstractNumId")) else { continue };
        let model = numbering
            .root
            .elements()
            .find(|element| element.name == "w:abstractNum" && element.attribute("w:abstractNumId").as_ref() == Some(&model));
        for level in model.into_iter().flat_map(Element::elements).filter(|element| element.name == "w:lvl") {
            let format = level.value("w:numFmt").unwrap_or_default();
            if let Some(number) = level.attribute("w:ilvl") {
                found.insert((id.clone(), number), !matches!(format.as_str(), "bullet" | "none" | ""));
            }
        }
    }
    Ok(found)
}

/// «heading 2» es el nivel 2 en cualquier idioma de Word.
fn heading_level(style: &str) -> Option<usize> {
    if style == "title" {
        return Some(1);
    }
    style.strip_prefix("heading ")?.trim().parse().ok().filter(|level| (1..=9).contains(level))
}

/// Se ha encendido con `<w:b/>` y no apagado con `<w:b w:val="0"/>`.
fn is_on(properties: Option<&Element>, name: &str) -> bool {
    properties
        .and_then(|properties| properties.find(name))
        .is_some_and(|flag| !matches!(flag.attribute("w:val").as_deref(), Some("0" | "false" | "none")))
}

impl Reading {
    fn blocks(&self, parent: &Element, lines: &mut Vec<(Line, String)>) {
        for element in parent.elements() {
            match element.name.as_str() {
                "w:p" => {
                    if let Some(line) = self.paragraph(element) {
                        lines.push(line);
                    }
                }
                "w:tbl" => {
                    let table = self.table(element);
                    if !table.is_empty() {
                        lines.push((Line::Other, table));
                    }
                }
                "w:sectPr" | "w:del" | "w:moveFrom" => {}
                // Controles de contenido, inserciones con seguimiento, etcétera.
                _ => self.blocks(element, lines),
            }
        }
    }

    fn paragraph(&self, paragraph: &Element) -> Option<(Line, String)> {
        let properties = paragraph.find("w:pPr");
        let style = properties.and_then(|p| p.value("w:pStyle")).unwrap_or_default();
        let style = self.styles.get(&style).cloned().unwrap_or_else(|| style.to_lowercase());
        let level = heading_level(&style);
        let mut pieces = Vec::new();
        let mut boxes = Vec::new();
        self.runs(paragraph, None, &mut pieces, &mut boxes);
        // Un título ya va en negrita: marcarla sería ruido.
        let text = join_pieces(&pieces, level.is_none());
        let mut text = text.trim().to_string();
        for (_, content) in boxes {
            text = if text.is_empty() { content } else { format!("{text}\n\n{content}") };
        }
        if text.is_empty() {
            return None;
        }
        if let Some(level) = level {
            return Some((Line::Other, format!("{} {}", "#".repeat(level.min(6)), text.replace('\n', " "))));
        }
        let list = properties.and_then(|p| p.find("w:numPr"));
        let id = list.and_then(|list| list.value("w:numId")).filter(|id| id != "0");
        let depth = list.and_then(|list| list.value("w:ilvl")).unwrap_or_else(|| "0".into());
        let from_style = style.starts_with("list bullet") || style.starts_with("list number");
        if id.is_some() || from_style {
            let numbered = match id {
                Some(id) => self.numbered.get(&(id, depth.clone())).copied().unwrap_or(false),
                None => style.starts_with("list number"),
            };
            let depth = depth.parse::<usize>().unwrap_or(0).min(8);
            let mark = if numbered { "1." } else { "-" };
            return Some((Line::Item, format!("{}{mark} {text}", "   ".repeat(depth))));
        }
        Some((Line::Other, text))
    }

    fn runs(&self, parent: &Element, link: Option<&str>, pieces: &mut Vec<Piece>, boxes: &mut Vec<(Line, String)>) {
        for element in parent.elements() {
            match element.name.as_str() {
                "w:r" => {
                    let properties = element.find("w:rPr");
                    if is_on(properties, "w:vanish") {
                        continue;
                    }
                    let mut text = String::new();
                    for part in element.elements() {
                        match part.name.as_str() {
                            "w:t" => text.push_str(&part.text()),
                            "w:tab" => text.push('\t'),
                            "w:br" | "w:cr" => text.push('\n'),
                            "w:noBreakHyphen" => text.push('-'),
                            // La versión nueva y la de repuesto dicen lo mismo.
                            "mc:AlternateContent" => {
                                part.find("mc:Choice").into_iter().for_each(|choice| self.text_boxes(choice, boxes));
                            }
                            "w:drawing" | "w:pict" => self.text_boxes(part, boxes),
                            _ => {}
                        }
                    }
                    pieces.push(Piece {
                        text,
                        bold: is_on(properties, "w:b"),
                        italic: is_on(properties, "w:i"),
                        link: link.map(str::to_string),
                    });
                }
                "w:hyperlink" => {
                    let target = element.attribute("r:id").and_then(|id| self.links.get(&id));
                    self.runs(element, target.map(String::as_str).or(link), pieces, boxes);
                }
                "w:del" | "w:moveFrom" | "w:pPr" => {}
                _ => self.runs(element, link, pieces, boxes),
            }
        }
    }

    fn text_boxes(&self, parent: &Element, boxes: &mut Vec<(Line, String)>) {
        for element in parent.elements() {
            if element.name == "w:txbxContent" {
                self.blocks(element, boxes);
            } else {
                self.text_boxes(element, boxes);
            }
        }
    }

    fn table(&self, table: &Element) -> String {
        let mut rows: Vec<Vec<String>> = Vec::new();
        for row in descendants(table, "w:tr", "w:tbl") {
            let mut cells = Vec::new();
            for cell in descendants(row, "w:tc", "w:tbl") {
                let mut lines = Vec::new();
                self.blocks(cell, &mut lines);
                let text: Vec<String> = lines.into_iter().map(|(_, line)| line).collect();
                cells.push(text.join("<br>").replace("\n\n", "<br>").replace('\n', "<br>").replace('|', "\\|"));
                // Una celda combinada ocupa el sitio de varias.
                let span = cell.find("w:tcPr").and_then(|p| p.value("w:gridSpan")).and_then(|span| span.parse().ok());
                cells.extend(std::iter::repeat_n(String::new(), span.unwrap_or(1_usize).clamp(1, 64) - 1));
            }
            rows.push(cells);
        }
        markdown_table(&rows)
    }
}

/// Descendientes con ese nombre, sin entrar en otras tablas ni en ellos mismos.
fn descendants<'a>(parent: &'a Element, name: &str, stop: &str) -> Vec<&'a Element> {
    let mut found = Vec::new();
    for element in parent.elements() {
        if element.name == name {
            found.push(element);
        } else if element.name != stop {
            found.extend(descendants(element, name, stop));
        }
    }
    found
}

pub fn markdown_table(rows: &[Vec<String>]) -> String {
    let width = rows.iter().map(Vec::len).max().unwrap_or(0);
    if width == 0 {
        return String::new();
    }
    let mut out = String::new();
    for (index, row) in rows.iter().enumerate() {
        if index > 0 {
            out.push('\n');
        }
        out.push('|');
        for column in 0..width {
            out.push(' ');
            out.push_str(row.get(column).map_or("", String::as_str));
            out.push_str(" |");
        }
        if index == 0 {
            out.push_str("\n|");
            out.push_str(&"---|".repeat(width));
        }
    }
    out
}

struct Piece {
    text: String,
    bold: bool,
    italic: bool,
    link: Option<String>,
}

/// Une los trozos iguales antes de poner marcas: Word parte las frases por
/// cualquier sitio.
fn join_pieces(pieces: &[Piece], emphasis: bool) -> String {
    let mut merged: Vec<Piece> = Vec::new();
    for piece in pieces.iter().filter(|piece| !piece.text.is_empty()) {
        let (bold, italic) = (piece.bold && emphasis, piece.italic && emphasis);
        match merged.last_mut() {
            Some(last) if (last.bold, last.italic, &last.link) == (bold, italic, &piece.link) => {
                last.text.push_str(&piece.text);
            }
            _ => merged.push(Piece { text: piece.text.clone(), bold, italic, link: piece.link.clone() }),
        }
    }
    let mut out = String::new();
    for piece in merged {
        // Las marcas van pegadas al texto; los espacios, fuera.
        let inner = piece.text.trim();
        if inner.is_empty() || inner.contains('\n') {
            out.push_str(&piece.text);
            continue;
        }
        let start = piece.text.len() - piece.text.trim_start().len();
        out.push_str(&piece.text[..start]);
        let marks = match (piece.bold, piece.italic) {
            (true, true) => "***",
            (true, false) => "**",
            (false, true) => "*",
            (false, false) => "",
        };
        match &piece.link {
            Some(link) => out.push_str(&format!("{marks}[{inner}]({link}){marks}")),
            None => out.push_str(&format!("{marks}{inner}{marks}")),
        }
        out.push_str(&piece.text[start + inner.len()..]);
    }
    out
}


//! Crear documentos de Word y retocar los que ya existen.

use super::markdown::{self, plain, Align, Block, Span};
use super::word::{main_part, neighbour};
use super::xml::{Document, Element, Node};
use super::{Package, OFFICE_RELATIONS};
use anyhow::{bail, Context, Result};

const W: &str = "http://schemas.openxmlformats.org/wordprocessingml/2006/main";
const WORD_TYPE: &str = "application/vnd.openxmlformats-officedocument.wordprocessingml";
const FONT: &str = "Calibri";
const MONO: &str = "Consolas";
pub const DARK: &str = "1F3864";
const GREY: &str = "595959";
/// Margen de 2,5 cm en vigésimas de punto.
const MARGIN: u32 = 1418;
const LONG: usize = 2_500;

/// Nombre interno, tamaño en medios puntos, color, y espacio antes y después.
const HEADINGS: [(&str, u32, &str, u32, u32); 4] = [
    ("heading 1", 32, DARK, 360, 120),
    ("heading 2", 27, DARK, 280, 100),
    ("heading 3", 24, DARK, 220, 80),
    ("heading 4", 22, GREY, 200, 60),
];

fn el(name: &str) -> Element {
    Element::new(name)
}

fn val(name: &str, value: impl AsRef<str>) -> Element {
    el(name).with("w:val", value)
}

fn num(name: &str, value: impl ToString) -> Element {
    val(name, value.to_string())
}

// ----------------------------------------------- Bloques de Markdown a Word ---

/// Lo que los bloques nuevos necesitan que exista en el resto del documento.
struct Composer {
    /// Identificadores de los estilos de título, que cambian con el idioma.
    headings: Vec<String>,
    title: Option<String>,
    /// Primer número de lista libre. Cada lista numerada usa el suyo.
    next_list: u32,
    bullets: u32,
    lists: Vec<(usize, u32, u64)>,
    links: Vec<(String, String)>,
    /// Ancho del texto, para repartir las columnas.
    width: u32,
}

impl Composer {
    fn blocks(&mut self, blocks: &[Block]) -> Vec<Element> {
        let mut out = Vec::new();
        for (index, block) in blocks.iter().enumerate() {
            match block {
                Block::Heading { level, spans } => {
                    let style = match &self.title {
                        Some(title) if index == 0 && *level == 1 => title.clone(),
                        _ => self.headings[usize::from((*level).clamp(1, 4)) - 1].clone(),
                    };
                    let properties = el("w:pPr").child(val("w:pStyle", style));
                    out.push(self.paragraph(properties, spans, false));
                }
                Block::Paragraph { spans, quote, indent } => {
                    let mut properties = el("w:pPr");
                    let left = 360 * u32::from(*indent) + if *quote { 340 } else { 0 };
                    if *quote {
                        let bar = val("w:left", "single").with("w:sz", "18").with("w:space", "10").with("w:color", "BFBFBF");
                        properties = properties.child(el("w:pBdr").child(bar));
                    }
                    if left > 0 {
                        properties = properties.child(el("w:ind").with("w:left", left.to_string()));
                    }
                    out.push(self.paragraph(properties, spans, *quote));
                }
                Block::Item { spans, level, list, number } => {
                    let id = match number {
                        None => self.bullets,
                        Some(first) => self.numbered(*list, *first),
                    };
                    let last = !matches!(blocks.get(index + 1), Some(Block::Item { .. }));
                    let properties = el("w:pPr")
                        .child(el("w:numPr").child(num("w:ilvl", level)).child(num("w:numId", id)))
                        .child(el("w:spacing").with("w:after", if last { "160" } else { "60" }));
                    out.push(self.paragraph(properties, spans, false));
                }
                Block::Code(text) => {
                    let mut border = el("w:pBdr");
                    for side in ["w:top", "w:left", "w:bottom", "w:right"] {
                        border = border.child(val(side, "single").with("w:sz", "4").with("w:space", "4").with("w:color", "D9D9D9"));
                    }
                    let properties = el("w:pPr")
                        .child(border)
                        .child(val("w:shd", "clear").with("w:color", "auto").with("w:fill", "F5F5F5"))
                        .child(el("w:spacing").with("w:line", "240").with("w:lineRule", "auto"));
                    let mut run = el("w:r").child(run_properties(&Span { code: true, ..Span::default() }, false));
                    push_text(&mut run, text);
                    out.push(el("w:p").child(properties).child(run));
                }
                Block::Table { align, rows } => {
                    out.push(self.table(align, rows));
                    // Word une dos tablas seguidas si no hay nada en medio.
                    out.push(el("w:p").child(
                        el("w:pPr").child(el("w:spacing").with("w:after", "0").with("w:line", "200").with("w:lineRule", "exact")),
                    ));
                }
                Block::Rule => {
                    let line = val("w:bottom", "single").with("w:sz", "6").with("w:space", "1").with("w:color", "BFBFBF");
                    out.push(el("w:p").child(el("w:pPr").child(el("w:pBdr").child(line))));
                }
                Block::PageBreak => {
                    out.push(el("w:p").child(el("w:r").child(el("w:br").with("w:type", "page"))));
                }
            }
        }
        out
    }

    fn numbered(&mut self, list: usize, first: u64) -> u32 {
        if let Some((_, id, _)) = self.lists.iter().find(|(known, _, _)| *known == list) {
            return *id;
        }
        let id = self.next_list;
        self.next_list += 1;
        self.lists.push((list, id, first));
        id
    }

    fn paragraph(&mut self, properties: Element, spans: &[Span], muted: bool) -> Element {
        let mut paragraph = el("w:p");
        if !properties.children.is_empty() {
            paragraph = paragraph.child(properties);
        }
        for span in spans {
            let mut run = el("w:r");
            let format = run_properties(span, muted);
            if !format.children.is_empty() {
                run = run.child(format);
            }
            push_text(&mut run, &span.text);
            paragraph = match &span.link {
                Some(link) => paragraph.child(el("w:hyperlink").with("r:id", self.link(link)).child(run)),
                None => paragraph.child(run),
            };
        }
        paragraph
    }

    /// Identificador provisional: el definitivo lo pone el paquete al guardar.
    fn link(&mut self, target: &str) -> String {
        if let Some((_, id)) = self.links.iter().find(|(known, _)| known == target) {
            return id.clone();
        }
        let id = format!("novaLink{}", self.links.len() + 1);
        self.links.push((target.into(), id.clone()));
        id
    }

    fn table(&mut self, align: &[Align], rows: &[Vec<Vec<Span>>]) -> Element {
        let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let widths = column_widths(rows, columns, self.width as f32);
        let mut borders = el("w:tblBorders");
        for side in ["w:top", "w:left", "w:bottom", "w:right", "w:insideH", "w:insideV"] {
            borders = borders.child(val(side, "single").with("w:sz", "4").with("w:space", "0").with("w:color", "BFBFBF"));
        }
        let mut margins = el("w:tblCellMar");
        for (side, width) in [("w:top", "60"), ("w:left", "110"), ("w:bottom", "60"), ("w:right", "110")] {
            margins = margins.child(el(side).with("w:w", width).with("w:type", "dxa"));
        }
        let total: u32 = widths.iter().map(|width| *width as u32).sum();
        let mut table = el("w:tbl").child(
            el("w:tblPr")
                .child(el("w:tblW").with("w:w", total.to_string()).with("w:type", "dxa"))
                .child(borders)
                .child(el("w:tblLayout").with("w:type", "fixed"))
                .child(margins),
        );
        let mut grid = el("w:tblGrid");
        for width in &widths {
            grid = grid.child(el("w:gridCol").with("w:w", (*width as u32).to_string()));
        }
        table = table.child(grid);
        for (index, cells) in rows.iter().enumerate() {
            let header = index == 0;
            let mut properties = el("w:trPr").child(el("w:cantSplit"));
            if header {
                properties = properties.child(el("w:tblHeader"));
            }
            let mut row = el("w:tr").child(properties);
            for (column, width) in widths.iter().enumerate() {
                let mut format = el("w:tcPr").child(el("w:tcW").with("w:w", (*width as u32).to_string()).with("w:type", "dxa"));
                if header {
                    format = format.child(val("w:shd", "clear").with("w:color", "auto").with("w:fill", "E7ECF4"));
                }
                let mut properties = el("w:pPr").child(el("w:spacing").with("w:after", "0"));
                match align.get(column) {
                    Some(Align::Right) => properties = properties.child(val("w:jc", "right")),
                    Some(Align::Center) => properties = properties.child(val("w:jc", "center")),
                    _ => {}
                }
                let mut spans = cells.get(column).cloned().unwrap_or_default();
                if header {
                    spans.iter_mut().for_each(|span| span.bold = true);
                }
                row = row.child(el("w:tc").child(format).child(self.paragraph(properties, &spans, false)));
            }
            table = table.child(row);
        }
        table
    }
}

/// Reparte el ancho según lo que ocupa cada columna, sin dejar ninguna
/// demasiado estrecha para su palabra más larga.
pub fn column_widths(rows: &[Vec<Vec<Span>>], columns: usize, total: f32) -> Vec<f32> {
    let mut wanted = vec![0_f32; columns];
    let mut needed = vec![0_f32; columns];
    for row in rows {
        for (column, cell) in row.iter().enumerate() {
            let text = plain(cell);
            for line in text.lines() {
                wanted[column] = wanted[column].max(line.chars().count() as f32 + 3.0);
            }
            for word in text.split_whitespace() {
                needed[column] = needed[column].max(word.chars().count() as f32 + 3.0);
            }
        }
    }
    let wanted: Vec<f32> = wanted.iter().map(|width| width.clamp(6.0, 60.0)).collect();
    let needed: Vec<f32> = needed.iter().zip(&wanted).map(|(needed, wanted)| needed.clamp(5.0, 24.0).min(*wanted)).collect();
    let (all, least): (f32, f32) = (wanted.iter().sum(), needed.iter().sum());
    // Unos 90 caracteres caben en el ancho de una página vertical.
    let room = total / 9070.0 * 90.0;
    if all <= room || least >= room {
        let base = if all <= room { &wanted } else { &needed };
        let sum: f32 = base.iter().sum();
        return base.iter().map(|width| width / sum * total).collect();
    }
    let spare = (room - least) / (all - least);
    needed.iter().zip(&wanted).map(|(needed, wanted)| (needed + (wanted - needed) * spare) / room * total).collect()
}

fn run_properties(span: &Span, muted: bool) -> Element {
    // El orden lo fija el esquema de Word.
    let mut format = el("w:rPr");
    if span.code {
        format = format.child(el("w:rFonts").with("w:ascii", MONO).with("w:hAnsi", MONO).with("w:cs", MONO));
    }
    if span.bold {
        format = format.child(el("w:b"));
    }
    if span.italic {
        format = format.child(el("w:i"));
    }
    if span.strike {
        format = format.child(el("w:strike"));
    }
    if span.link.is_some() {
        format = format.child(val("w:color", "0563C1"));
    } else if muted {
        format = format.child(val("w:color", GREY));
    }
    if span.code {
        format = format.child(val("w:sz", "20"));
    }
    if span.link.is_some() {
        format = format.child(val("w:u", "single"));
    }
    format
}

fn push_text(run: &mut Element, text: &str) {
    for (index, line) in text.split('\n').enumerate() {
        if index > 0 {
            run.children.push(Node::Element(el("w:br")));
        }
        for (index, part) in line.split('\t').enumerate() {
            if index > 0 {
                run.children.push(Node::Element(el("w:tab")));
            }
            if !part.is_empty() {
                run.children.push(Node::Element(el("w:t").with("xml:space", "preserve").containing(part)));
            }
        }
    }
}

// -------------------------------------------------------------- Documento ---

pub struct Page {
    pub landscape: bool,
}

/// Documento nuevo, listo para abrir en Word.
pub fn create(content: &str, title: &str, page: &Page) -> Result<Vec<u8>> {
    let blocks = markdown::parse(content);
    if blocks.is_empty() {
        bail!("El documento está vacío.");
    }
    let (width, height) = if page.landscape { (16_838, 11_906) } else { (11_906, 16_838) };
    let mut composer = Composer {
        headings: (1..=4).map(|level| format!("Heading{level}")).collect(),
        title: Some("Title".into()),
        next_list: 2,
        bullets: 1,
        lists: Vec::new(),
        links: Vec::new(),
        width: width - 2 * MARGIN,
    };
    let mut body = el("w:body");
    body.children.extend(composer.blocks(&blocks).into_iter().map(Node::Element));

    let mut package = Package::new();
    package.put("[Content_Types].xml", content_types());
    package.relate("", "officeDocument", "word/document.xml", false)?;
    package.put("docProps/core.xml", core_properties(title));
    package.declare("docProps/core.xml", "application/vnd.openxmlformats-package.core-properties+xml")?;
    package.relate("", "http://schemas.openxmlformats.org/package/2006/relationships/metadata/core-properties", "docProps/core.xml", false)?;

    let mut section = el("w:sectPr");
    // En una carta de una página, el número sobra.
    if content.chars().count() > LONG || blocks.contains(&Block::PageBreak) {
        package.put("word/footer1.xml", Document::new(footer()).to_bytes());
        package.declare("word/footer1.xml", &format!("{WORD_TYPE}.footer+xml"))?;
        let id = package.relate("word/document.xml", "footer", "footer1.xml", false)?;
        section = section.child(el("w:footerReference").with("w:type", "default").with("r:id", id));
    }
    let mut size = el("w:pgSz").with("w:w", width.to_string()).with("w:h", height.to_string());
    if page.landscape {
        size.set("w:orient", "landscape");
    }
    let margin = MARGIN.to_string();
    section = section.child(size).child(
        el("w:pgMar")
            .with("w:top", &margin)
            .with("w:right", &margin)
            .with("w:bottom", &margin)
            .with("w:left", &margin)
            .with("w:header", "709")
            .with("w:footer", "709")
            .with("w:gutter", "0"),
    );
    body = body.child(section);

    package.put("word/styles.xml", Document::new(styles()).to_bytes());
    package.declare("word/styles.xml", &format!("{WORD_TYPE}.styles+xml"))?;
    package.relate("word/document.xml", "styles", "styles.xml", false)?;
    let mut numbering = el("w:numbering").with("xmlns:w", W);
    add_lists(&mut numbering, &composer, 0);
    package.put("word/numbering.xml", Document::new(numbering).to_bytes());
    package.declare("word/numbering.xml", &format!("{WORD_TYPE}.numbering+xml"))?;
    package.relate("word/document.xml", "numbering", "numbering.xml", false)?;
    package.put("word/settings.xml", Document::new(settings()).to_bytes());
    package.declare("word/settings.xml", &format!("{WORD_TYPE}.settings+xml"))?;
    package.relate("word/document.xml", "settings", "settings.xml", false)?;

    let mut document = el("w:document").with("xmlns:w", W).with("xmlns:r", OFFICE_RELATIONS).child(body);
    real_links(&mut package, "word/document.xml", &mut document, &composer.links)?;
    package.put("word/document.xml", Document::new(document).to_bytes());
    package.declare("word/document.xml", &format!("{WORD_TYPE}.document.main+xml"))?;
    package.to_bytes()
}

fn content_types() -> Vec<u8> {
    let default = |extension: &str, kind: &str| el("Default").with("Extension", extension).with("ContentType", kind);
    let root = el("Types")
        .with("xmlns", "http://schemas.openxmlformats.org/package/2006/content-types")
        .child(default("rels", "application/vnd.openxmlformats-package.relationships+xml"))
        .child(default("xml", "application/xml"));
    Document::new(root).to_bytes()
}

fn core_properties(title: &str) -> Vec<u8> {
    let now = chrono::Utc::now().format("%Y-%m-%dT%H:%M:%SZ").to_string();
    let date = |name: &str| el(name).with("xsi:type", "dcterms:W3CDTF").containing(&now);
    let root = el("cp:coreProperties")
        .with("xmlns:cp", "http://schemas.openxmlformats.org/package/2006/metadata/core-properties")
        .with("xmlns:dc", "http://purl.org/dc/elements/1.1/")
        .with("xmlns:dcterms", "http://purl.org/dc/terms/")
        .with("xmlns:xsi", "http://www.w3.org/2001/XMLSchema-instance")
        .child(el("dc:title").containing(title))
        .child(date("dcterms:created"))
        .child(date("dcterms:modified"));
    Document::new(root).to_bytes()
}

fn settings() -> Element {
    let compatible = val("w:compatSetting", "15")
        .with("w:name", "compatibilityMode")
        .with("w:uri", "http://schemas.microsoft.com/office/word");
    el("w:settings").with("xmlns:w", W).child(num("w:defaultTabStop", 708)).child(el("w:compat").child(compatible))
}

fn footer() -> Element {
    let run = |inner: Element| el("w:r").child(el("w:rPr").child(val("w:color", GREY)).child(val("w:sz", "18"))).child(inner);
    let mark = |kind: &str| run(el("w:fldChar").with("w:fldCharType", kind));
    let paragraph = el("w:p")
        .child(el("w:pPr").child(val("w:jc", "right")))
        .child(mark("begin"))
        .child(run(el("w:instrText").with("xml:space", "preserve").containing(" PAGE ")))
        .child(mark("separate"))
        .child(run(el("w:t").containing("1")))
        .child(mark("end"));
    el("w:ftr").with("xmlns:w", W).child(paragraph)
}

fn heading_style(level: usize, id: &str, parent: &str) -> Element {
    let (name, size, color, before, after) = HEADINGS[level];
    el("w:style")
        .with("w:type", "paragraph")
        .with("w:styleId", id)
        .child(val("w:name", name))
        .child(val("w:basedOn", parent))
        .child(val("w:next", parent))
        .child(num("w:uiPriority", 9))
        .child(el("w:qFormat"))
        .child(
            el("w:pPr")
                .child(el("w:keepNext"))
                .child(el("w:keepLines"))
                .child(el("w:spacing").with("w:before", before.to_string()).with("w:after", after.to_string()))
                .child(num("w:outlineLvl", level)),
        )
        .child(el("w:rPr").child(el("w:b")).child(val("w:color", color)).child(num("w:sz", size)))
}

fn styles() -> Element {
    let font = el("w:rFonts").with("w:ascii", FONT).with("w:hAnsi", FONT).with("w:eastAsia", FONT).with("w:cs", FONT);
    let spacing = el("w:spacing").with("w:after", "160").with("w:line", "271").with("w:lineRule", "auto");
    let normal = el("w:style")
        .with("w:type", "paragraph")
        .with("w:default", "1")
        .with("w:styleId", "Normal")
        .child(val("w:name", "Normal"))
        .child(el("w:qFormat"));
    let title = el("w:style")
        .with("w:type", "paragraph")
        .with("w:styleId", "Title")
        .child(val("w:name", "Title"))
        .child(val("w:basedOn", "Normal"))
        .child(val("w:next", "Normal"))
        .child(num("w:uiPriority", 10))
        .child(el("w:qFormat"))
        .child(el("w:pPr").child(el("w:keepNext")).child(el("w:spacing").with("w:after", "240").with("w:line", "240").with("w:lineRule", "auto")))
        .child(el("w:rPr").child(el("w:b")).child(val("w:color", DARK)).child(num("w:sz", 44)));
    let mut root = el("w:styles")
        .with("xmlns:w", W)
        .child(
            el("w:docDefaults")
                .child(el("w:rPrDefault").child(el("w:rPr").child(font).child(num("w:sz", 22)).child(num("w:szCs", 22))))
                .child(el("w:pPrDefault").child(el("w:pPr").child(spacing))),
        )
        .child(normal)
        .child(title);
    for level in 0..HEADINGS.len() {
        root = root.child(heading_style(level, &format!("Heading{}", level + 1), "Normal"));
    }
    root
}

/// Añade los modelos de lista y una lista por cada una que se ha usado. Los
/// modelos van siempre delante de las listas.
fn add_lists(numbering: &mut Element, composer: &Composer, first_model: u32) {
    let mut models = Vec::new();
    for (model, ordered) in [(first_model, false), (first_model + 1, true)] {
        let mut definition = el("w:abstractNum")
            .with("w:abstractNumId", model.to_string())
            .child(val("w:multiLevelType", "hybridMultilevel"));
        for level in 0..9_u32 {
            let (format, text) = if ordered {
                (["decimal", "lowerLetter", "lowerRoman"][level as usize % 3], format!("%{}.", level + 1))
            } else {
                ("bullet", ["•", "–", "▪"][level as usize % 3].to_string())
            };
            let indent = el("w:ind").with("w:left", (360 * (level + 1)).to_string()).with("w:hanging", "360");
            definition = definition.child(
                el("w:lvl")
                    .with("w:ilvl", level.to_string())
                    .child(num("w:start", 1))
                    .child(val("w:numFmt", format))
                    .child(val("w:lvlText", text))
                    .child(val("w:lvlJc", "left"))
                    .child(el("w:pPr").child(indent)),
            );
        }
        models.push(Node::Element(definition));
    }
    let at = numbering
        .children
        .iter()
        .position(|node| matches!(node, Node::Element(element) if element.name == "w:num"))
        .unwrap_or(numbering.children.len());
    numbering.children.splice(at..at, models);
    let mut lists = vec![el("w:num").with("w:numId", composer.bullets.to_string()).child(num("w:abstractNumId", first_model))];
    for (_, id, first) in &composer.lists {
        let mut list = el("w:num").with("w:numId", id.to_string()).child(num("w:abstractNumId", first_model + 1));
        for level in 0..9 {
            let start = num("w:startOverride", first);
            list = list.child(el("w:lvlOverride").with("w:ilvl", level.to_string()).child(start));
        }
        lists.push(list);
    }
    // Detrás de las demás listas, pero antes de lo que pueda seguirlas.
    let end = numbering
        .children
        .iter()
        .rposition(|node| matches!(node, Node::Element(element) if matches!(element.name.as_str(), "w:num" | "w:abstractNum")))
        .map_or(numbering.children.len(), |at| at + 1);
    numbering.children.splice(end..end, lists.into_iter().map(Node::Element));
}

fn real_links(package: &mut Package, part: &str, root: &mut Element, links: &[(String, String)]) -> Result<()> {
    let mut real = Vec::new();
    for (target, provisional) in links {
        real.push((provisional.clone(), package.relate(part, "hyperlink", target, true)?));
    }
    if !real.is_empty() {
        replace_links(root, &real);
    }
    Ok(())
}

fn replace_links(element: &mut Element, real: &[(String, String)]) {
    if element.name == "w:hyperlink" {
        if let Some((_, id)) = real.iter().find(|(old, _)| element.attribute("r:id").as_ref() == Some(old)) {
            element.set("r:id", id);
        }
    }
    element.elements_mut().for_each(|child| replace_links(child, real));
}

// ---------------------------------------------------------------- Cambios ---

#[derive(Debug, Clone, PartialEq)]
pub enum Change {
    /// Cambia un texto por otro con el formato que tenía.
    Replace { old: String, new: String, all: bool },
    /// Añade contenido detrás del párrafo o la tabla donde está ese texto.
    InsertAfter { after: String, content: String },
    Append { content: String },
}

/// Aplica los cambios a un documento sin tocar nada más.
pub fn edit(bytes: &[u8], changes: &[Change]) -> Result<Vec<u8>> {
    if changes.is_empty() {
        bail!("No se ha indicado ningún cambio.");
    }
    let mut package = Package::open(bytes)?;
    let part = main_part(&package)?;
    let mut document = package.xml(&part)?.context("No es un documento de Word válido.")?;
    if document.root.attribute("xmlns:w").as_deref() != Some(W) {
        bail!("El documento usa una variante de Word que Nova no sabe modificar. Crea uno nuevo.");
    }
    let mut composer = None;
    for change in changes {
        match change {
            Change::Replace { old, new, all } => {
                // El texto puede estar también en el encabezado o en el pie.
                let mut found = replace_in(&mut document.root, old, new, *all)?;
                if found == 0 {
                    for name in side_parts(&package, &part)? {
                        let Some(mut side) = package.xml(&name)? else { continue };
                        let times = replace_in(&mut side.root, old, new, *all)?;
                        if times > 0 {
                            package.put(&name, side.to_bytes());
                        }
                        found += times;
                    }
                }
                if found == 0 {
                    bail!(
                        "El texto «{}» no está en el documento, o está repartido en varios párrafos. Léelo con read_file y \
                         copia el texto exacto de un solo párrafo.",
                        super::shorten(old)
                    );
                }
            }
            Change::InsertAfter { content, .. } | Change::Append { content } => {
                if composer.is_none() {
                    composer = Some(guest_composer(&mut package, &part, &document.root)?);
                }
                let Some(composer) = composer.as_mut() else { continue };
                // Las listas de cada trozo son nuevas, aunque empiecen a contar igual.
                let shift = composer.lists.len() * 1_000 + 1_000;
                let mut blocks = markdown::parse(content);
                if blocks.is_empty() {
                    bail!("No hay contenido que añadir.");
                }
                for block in &mut blocks {
                    if let Block::Item { list, .. } = block {
                        *list += shift;
                    }
                }
                let added: Vec<Node> = composer.blocks(&blocks).into_iter().map(Node::Element).collect();
                let body = document.root.find_mut("w:body").context("No es un documento de Word válido.")?;
                let at = match change {
                    Change::InsertAfter { after, .. } => place_after(body, after)?,
                    _ => body
                        .children
                        .iter()
                        .rposition(|node| matches!(node, Node::Element(element) if element.name == "w:sectPr"))
                        .unwrap_or(body.children.len()),
                };
                body.children.splice(at..at, added);
            }
        }
    }
    if let Some(composer) = &composer {
        document.root.set("xmlns:r", OFFICE_RELATIONS);
        real_links(&mut package, &part, &mut document.root, &composer.links)?;
        add_numbering(&mut package, &part, composer)?;
    }
    package.put(&part, document.to_bytes());
    package.to_bytes()
}

fn side_parts(package: &Package, part: &str) -> Result<Vec<String>> {
    Ok(package
        .relations(part)?
        .into_iter()
        .filter(|(_, kind, _)| ["/header", "/footer", "/footnotes"].iter().any(|end| kind.ends_with(end)))
        .map(|(_, _, target)| target)
        .collect())
}

fn numbering_part(package: &Package, part: &str) -> Result<Option<String>> {
    Ok(package.relations(part)?.into_iter().find(|(_, kind, _)| kind.ends_with("/numbering")).map(|(_, _, target)| target))
}

/// Mayor número usado en un atributo, para no repetirlo.
fn highest(root: &Element, name: &str, attribute: &str) -> u32 {
    root.elements()
        .filter(|element| element.name == name)
        .filter_map(|element| element.attribute(attribute)?.parse().ok())
        .max()
        .unwrap_or(0)
}

/// Prepara un documento ajeno para recibir bloques: usa sus estilos de título
/// y le añade los que no tenga.
fn guest_composer(package: &mut Package, part: &str, root: &Element) -> Result<Composer> {
    let name = package
        .relations(part)?
        .into_iter()
        .find(|(_, kind, _)| kind.ends_with("/styles"))
        .map_or_else(|| neighbour(part, "styles.xml"), |(_, _, target)| target);
    let mut headings = Vec::new();
    match package.xml(&name)? {
        Some(mut styles) => {
            let known: Vec<(String, String, bool)> = styles
                .root
                .elements()
                .filter(|style| style.name == "w:style")
                .filter_map(|style| {
                    let default = style.attribute("w:type").as_deref() == Some("paragraph")
                        && matches!(style.attribute("w:default").as_deref(), Some("1" | "true"));
                    Some((style.attribute("w:styleId")?, style.value("w:name")?.to_lowercase(), default))
                })
                .collect();
            let normal = known.iter().find(|(_, _, default)| *default).map_or("Normal".into(), |(id, _, _)| id.clone());
            let mut added = false;
            for (level, (style, ..)) in HEADINGS.iter().enumerate() {
                let id = known.iter().find(|(_, name, _)| name == style).map(|(id, _, _)| id.clone());
                headings.push(id.unwrap_or_else(|| {
                    let id = format!("NovaHeading{}", level + 1);
                    styles.root.children.push(Node::Element(heading_style(level, &id, &normal)));
                    added = true;
                    id
                }));
            }
            if added {
                package.put(&name, styles.to_bytes());
            }
        }
        None => {
            headings = (1..=4).map(|level| format!("Heading{level}")).collect();
            package.put(&name, Document::new(styles()).to_bytes());
            package.declare(&name, &format!("{WORD_TYPE}.styles+xml"))?;
            package.relate(part, "styles", "styles.xml", false)?;
        }
    }
    let used = match numbering_part(package, part)?.map(|name| package.xml(&name)).transpose()?.flatten() {
        Some(numbering) => highest(&numbering.root, "w:num", "w:numId"),
        None => 0,
    };
    let number = |element: Option<&Element>, name: &str| -> Option<u32> { element?.attribute(name)?.parse().ok() };
    let section = root.path(&["w:body", "w:sectPr"]);
    let (page, margins) = (section.and_then(|s| s.find("w:pgSz")), section.and_then(|s| s.find("w:pgMar")));
    let width = number(page, "w:w").unwrap_or(11_906).saturating_sub(
        number(margins, "w:left").unwrap_or(MARGIN).saturating_add(number(margins, "w:right").unwrap_or(MARGIN)),
    );
    Ok(Composer {
        headings,
        title: None,
        bullets: used + 1,
        next_list: used + 2,
        lists: Vec::new(),
        links: Vec::new(),
        width: width.max(3_000),
    })
}

fn add_numbering(package: &mut Package, part: &str, composer: &Composer) -> Result<()> {
    let known = numbering_part(package, part)?;
    let name = known.clone().unwrap_or_else(|| neighbour(part, "numbering.xml"));
    let mut numbering = match &known {
        Some(name) => package.xml(name)?.context("Las listas del documento están dañadas.")?,
        None => Document::new(el("w:numbering").with("xmlns:w", W)),
    };
    let first = highest(&numbering.root, "w:abstractNum", "w:abstractNumId") + 1;
    add_lists(&mut numbering.root, composer, first);
    package.put(&name, numbering.to_bytes());
    if known.is_none() {
        package.declare(&name, &format!("{WORD_TYPE}.numbering+xml"))?;
        package.relate(part, "numbering", "numbering.xml", false)?;
    }
    Ok(())
}

fn body_text(element: &Element) -> String {
    let mut out = String::new();
    for child in element.elements() {
        match child.name.as_str() {
            "w:t" => out.push_str(&child.text()),
            "w:tab" => out.push('\t'),
            "w:br" | "w:cr" => out.push('\n'),
            "w:del" | "w:moveFrom" | "mc:Fallback" | "w:pPr" | "w:rPr" => {}
            _ => {
                out.push_str(&body_text(child));
                if child.name == "w:p" {
                    out.push('\n');
                }
            }
        }
    }
    out
}

fn place_after(body: &Element, after: &str) -> Result<usize> {
    let wanted = after.trim();
    let stripped = markdown::strip(wanted);
    let texts: Vec<(usize, String)> = body
        .children
        .iter()
        .enumerate()
        .filter_map(|(index, node)| match node {
            Node::Element(element) if element.name != "w:sectPr" => Some((index, body_text(element))),
            _ => None,
        })
        .collect();
    for text in [wanted, stripped.trim()] {
        // Un párrafo que es justo ese texto gana a los que solo lo contienen.
        let exact: Vec<usize> = texts.iter().filter(|(_, found)| found.trim() == text).map(|(index, _)| *index).collect();
        let holding: Vec<usize> = texts.iter().filter(|(_, found)| found.contains(text)).map(|(index, _)| *index).collect();
        match (text.is_empty(), exact.as_slice(), holding.as_slice()) {
            (true, ..) | (_, _, []) => {}
            (_, [one], _) | (_, _, [one]) => return Ok(one + 1),
            _ => bail!("El texto «{}» aparece varias veces. Usa un trozo que solo salga una.", super::shorten(after)),
        }
    }
    bail!("El texto «{}» no está en el documento.", super::shorten(after))
}

/// Un trozo de texto de un párrafo. Tabuladores y saltos no se escriben como
/// texto, pero ocupan un carácter al buscar.
struct Piece<'a> {
    node: &'a mut Element,
    text: String,
}

fn pieces<'a>(element: &'a mut Element, out: &mut Vec<Piece<'a>>) {
    for child in element.elements_mut() {
        match child.name.as_str() {
            "w:t" => {
                let text = child.text();
                out.push(Piece { node: child, text });
            }
            "w:tab" => out.push(Piece { node: child, text: "\t".into() }),
            "w:br" | "w:cr" => out.push(Piece { node: child, text: "\n".into() }),
            // Los párrafos de un cuadro de texto se tratan aparte.
            "w:p" | "w:pPr" | "w:rPr" | "w:del" | "w:moveFrom" => {}
            _ => pieces(child, out),
        }
    }
}

fn replace_in(root: &mut Element, old: &str, new: &str, all: bool) -> Result<usize> {
    let old = old.trim_matches('\n');
    let stripped = markdown::strip(old);
    let mut choices = vec![(old.to_string(), new.trim_matches('\n').to_string())];
    // El modelo copia lo que ha leído, con sus marcas de Markdown.
    if !stripped.is_empty() && stripped != old {
        choices.push((stripped, markdown::strip(new)));
    }
    for (old, new) in choices {
        if old.trim().is_empty() {
            bail!("Falta el texto que hay que cambiar.");
        }
        let times = count(root, &old);
        if times > 1 && !all {
            bail!(
                "El texto «{}» aparece {times} veces. Añade contexto para que sea único, o usa \"all\":true para cambiarlas todas.",
                super::shorten(&old)
            );
        }
        if times > 0 {
            change(root, &old, &new);
            settle(root);
            return Ok(times);
        }
    }
    Ok(0)
}

fn count(element: &mut Element, old: &str) -> usize {
    let mut times = 0;
    if element.name == "w:p" {
        let mut found = Vec::new();
        pieces(element, &mut found);
        times += found.iter().map(|piece| piece.text.as_str()).collect::<String>().matches(old).count();
    }
    // La copia para versiones antiguas repite el texto, pero no cuenta dos veces.
    element.elements_mut().filter(|child| child.name != "mc:Fallback").map(|child| count(child, old)).sum::<usize>() + times
}

fn change(element: &mut Element, old: &str, new: &str) {
    if element.name == "w:p" {
        let mut found = Vec::new();
        pieces(element, &mut found);
        let whole: String = found.iter().map(|piece| piece.text.as_str()).collect();
        let places: Vec<usize> = whole.match_indices(old).map(|(at, _)| at).collect();
        // De atrás adelante, para que las posiciones sigan valiendo.
        for at in places.into_iter().rev() {
            let (mut start, mut written) = (0, false);
            for piece in &mut found {
                let end = start + piece.text.len();
                let (from, to) = (at.max(start), (at + old.len()).min(end));
                if from < to {
                    let replacement = if written { "" } else { new };
                    piece.text.replace_range(from - start..to - start, replacement);
                    written = true;
                }
                // Posición en el texto original: lo cambiado ya queda atrás.
                start = end;
            }
        }
        for piece in found {
            let same = match piece.node.name.as_str() {
                "w:t" => piece.node.text() == piece.text,
                "w:tab" => piece.text == "\t",
                _ => piece.text == "\n",
            };
            if !same {
                rewrite(piece.node, &piece.text);
            }
        }
        let empty = !whole.is_empty() && whole.replace(old, new).is_empty();
        if empty && !holds(element, &["w:drawing", "w:pict", "w:object", "w:sectPr"]) {
            element.set(EMPTIED, "1");
        }
    }
    element.elements_mut().for_each(|child| change(child, old, new));
}

/// Un texto cambiado espera aquí a [`settle`], que sabe dónde ponerlo.
const PENDING: &str = "nova:t";
const EMPTIED: &str = "nova:empty";

fn rewrite(node: &mut Element, text: &str) {
    *node = el(PENDING).containing(text);
}

/// Escribe los textos cambiados, con sus saltos y tabuladores como los quiere
/// Word, y quita los párrafos que se han quedado sin nada.
fn settle(element: &mut Element) {
    for mut child in std::mem::take(&mut element.children) {
        if let Node::Element(inner) = &mut child {
            if inner.name == PENDING {
                push_text(element, &inner.text());
                continue;
            }
            settle(inner);
        }
        element.children.push(child);
    }
    // Una celda sin ningún párrafo dejaría el documento ilegible.
    let mut paragraphs = element.elements().filter(|child| child.name == "w:p").count();
    element.children.retain_mut(|node| match node {
        Node::Element(child) if child.attribute(EMPTIED).is_some() => {
            child.unset(EMPTIED);
            paragraphs -= 1;
            paragraphs == 0
        }
        _ => true,
    });
}

fn holds(element: &Element, names: &[&str]) -> bool {
    element.elements().any(|child| names.contains(&child.name.as_str()) || holds(child, names))
}

#[cfg(test)]
mod tests {
    use super::super::word;
    use super::*;

    const PAGE: Page = Page { landscape: false };

    fn new(content: &str) -> Vec<u8> {
        create(content, "Prueba", &PAGE).unwrap()
    }

    fn replace(old: &str, new: &str) -> Change {
        Change::Replace { old: old.into(), new: new.into(), all: false }
    }

    #[test]
    fn what_is_written_is_read_back() {
        let content = "# Informe\n\n## Datos\n\nHola **muy bien** y *algo* [web](https://a.es/?a=1&b=2).\n\n- uno\n   - dos\n1. tres\n1. cuatro\n\n\
                       | Mes | Euros |\n|---|---|\n| Enero | 5 < 6 & 7 |\n\nFin";
        let read = word::read(&new(content)).unwrap();
        // La cabecera de la tabla va en negrita.
        assert_eq!(read.replace("**Mes**", "Mes").replace("**Euros**", "Euros"), content);
    }

    #[test]
    fn text_changes_even_when_word_has_split_it() {
        let mut package = Package::open(&new("Hola mundo cruel")).unwrap();
        let mut document = package.xml("word/document.xml").unwrap().unwrap();
        let paragraph = document.root.find_mut("w:body").unwrap().find_mut("w:p").unwrap();
        paragraph.children.clear();
        for (text, bold) in [("Hola mu", true), ("ndo cr", false), ("uel", true)] {
            let span = Span { text: text.into(), bold, ..Span::default() };
            let mut run = el("w:r").child(run_properties(&span, false));
            push_text(&mut run, text);
            paragraph.children.push(Node::Element(run));
        }
        package.put("word/document.xml", document.to_bytes());
        let edited = edit(&package.to_bytes().unwrap(), &[replace("mundo cruel", "a\ntodos")]).unwrap();
        assert_eq!(word::read(&edited).unwrap(), "Hola a\ntodos");
        let edited = edit(&edited, &[replace("Hola ", "Adiós ")]).unwrap();
        assert_eq!(word::read(&edited).unwrap(), "Adiós a\ntodos");
    }

    #[test]
    fn every_place_changes_only_when_asked() {
        let document = new("{{n}} y {{n}}, {{n}}.\n\n| {{n}} |\n|---|\n| b |");
        assert!(edit(&document, &[replace("{{n}}", "Ana")]).unwrap_err().to_string().contains("4 veces"));
        let all = Change::Replace { old: "{{n}}".into(), new: "Ana María".into(), all: true };
        let text = word::read(&edit(&document, &[all]).unwrap()).unwrap();
        assert!(text.starts_with("Ana María y Ana María, Ana María.\n\n| **Ana María** |"), "{text}");
    }

    #[test]
    fn marks_copied_from_the_reading_are_understood() {
        let document = new("Total: **5 €** al mes");
        let edited = edit(&document, &[replace("Total: **5 €**", "Total: **6 €**")]).unwrap();
        assert_eq!(word::read(&edited).unwrap(), "Total: 6 € al mes");
        assert!(edit(&document, &[replace("nada", "x")]).unwrap_err().to_string().contains("no está"));
    }

    #[test]
    fn an_emptied_paragraph_disappears_but_a_cell_survives() {
        let document = new("uno\n\ndos\n\n| a | b |\n|---|---|\n| c | d |");
        let edited = edit(&document, &[replace("dos", ""), replace("c", "")]).unwrap();
        assert_eq!(word::read(&edited).unwrap(), "uno\n\n| **a** | **b** |\n|---|---|\n|  | d |");
    }

    #[test]
    fn content_is_added_in_its_place() {
        let document = new("# Título\n\nPrimero\n\n1. a\n2. b\n\nÚltimo");
        let changes = [
            Change::InsertAfter { after: "Primero".into(), content: "## Nuevo\n\n1. x\n2. y [z](https://z.es)".into() },
            Change::Append { content: "- fin".into() },
        ];
        let edited = edit(&document, &changes).unwrap();
        let expected = "# Título\n\nPrimero\n\n## Nuevo\n\n1. x\n1. y [z](https://z.es)\n1. a\n1. b\n\nÚltimo\n\n- fin";
        assert_eq!(word::read(&edited).unwrap(), expected);
        // Y se puede volver a cambiar.
        edit(&edited, &[Change::Append { content: "otra".into() }]).unwrap();
    }

    #[test]
    fn columns_fill_the_width() {
        let Block::Table { rows, .. } = &markdown::parse(&format!("| a | {} |\n|---|---|\n| 1 | b |", "palabra ".repeat(40)))[0]
        else {
            panic!()
        };
        let widths = column_widths(rows, 2, 9_070.0);
        assert!((widths.iter().sum::<f32>() - 9_070.0).abs() < 1.0);
        assert!(widths[0] > 300.0 && widths[1] > widths[0] * 5.0, "{widths:?}");
    }
}

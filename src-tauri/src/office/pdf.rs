//! PDF a partir de Markdown, con las letras dentro del archivo para que se vea
//! igual en cualquier equipo.

use super::compose::column_widths;
use super::markdown::{self, plain, Align, Block, Span};
use anyhow::{anyhow, bail, Context, Result};
use krilla::action::LinkAction;
use krilla::annotation::{Annotation, LinkAnnotation, Target};
use krilla::color::rgb;
use krilla::destination::XyzDestination;
use krilla::geom::{PathBuilder, Point, Rect};
use krilla::metadata::Metadata;
use krilla::outline::{Outline, OutlineNode};
use krilla::page::PageSettings;
use krilla::paint::Fill;
use krilla::text::{Font, GlyphId, KrillaGlyph};
use krilla::Document;
use skrifa::instance::{LocationRef, Size};
use skrifa::{FontRef, MetadataProvider};
use std::collections::BTreeSet;
use std::sync::LazyLock;

/// Primero las cuatro variantes del texto; después, la de código y la que
/// tiene los símbolos que faltan en las demás.
static FONTS: [&[u8]; 6] = [
    include_bytes!("../../fonts/Carlito-Regular.ttf"),
    include_bytes!("../../fonts/Carlito-Bold.ttf"),
    include_bytes!("../../fonts/Carlito-Italic.ttf"),
    include_bytes!("../../fonts/Carlito-BoldItalic.ttf"),
    include_bytes!("../../fonts/LiberationMono-Regular.ttf"),
    include_bytes!("../../fonts/DejaVuSans.ttf"),
];
const CODE: usize = 4;
const SYMBOLS: usize = 5;

type Rgb = (u8, u8, u8);
const BLACK: Rgb = (0, 0, 0);
const DARK: Rgb = (0x1f, 0x38, 0x64);
const GREY: Rgb = (0x59, 0x59, 0x59);
const LINE: Rgb = (0xbf, 0xbf, 0xbf);
const LINK: Rgb = (0x05, 0x63, 0xc1);

const MARGIN: f32 = 70.9;
const TEXT: f32 = 11.0;
const SPACING: f32 = 1.35;
const STEP: f32 = 18.0;

struct Face {
    font: FontRef<'static>,
    units: f32,
}

static FACES: LazyLock<Vec<Face>> = LazyLock::new(|| {
    FONTS
        .iter()
        .map(|data| {
            let font = FontRef::new(data).expect("letra incluida en la aplicación");
            let units = f32::from(font.metrics(Size::unscaled(), LocationRef::default()).units_per_em);
            Face { font, units }
        })
        .collect()
});

/// Glifo y ancho para un cuerpo de un punto.
fn glyph(face: usize, character: char) -> Option<(u32, f32)> {
    let face = &FACES[face];
    let id = face.font.charmap().map(character)?;
    let advance = face.font.glyph_metrics(Size::unscaled(), LocationRef::default()).advance_width(id)?;
    Some((id.to_u32(), advance / face.units))
}

#[derive(Debug, Clone, PartialEq)]
struct Run {
    text: String,
    face: usize,
    size: f32,
    color: Rgb,
    strike: bool,
    link: Option<String>,
    width: f32,
}

type Row = Vec<Run>;

enum Mark {
    Text { x: f32, y: f32, run: Run },
    Box { x: f32, y: f32, width: f32, height: f32, color: Rgb },
}

#[derive(Clone, Copy)]
struct Style {
    size: f32,
    color: Rgb,
    bold: bool,
}

struct Layout {
    width: f32,
    height: f32,
    pages: Vec<Vec<Mark>>,
    y: f32,
    outline: Vec<(u8, String, usize, f32)>,
    missing: BTreeSet<char>,
}

impl Layout {
    fn bottom(&self) -> f32 {
        self.height - MARGIN
    }

    fn new_page(&mut self) {
        self.pages.push(Vec::new());
        self.y = MARGIN;
    }

    fn at_top(&self) -> bool {
        self.y <= MARGIN
    }

    /// Pasa de página si no cabe lo que viene.
    fn need(&mut self, height: f32) {
        if self.y + height > self.bottom() && !self.at_top() {
            self.new_page();
        }
    }

    fn space(&mut self, height: f32) {
        if !self.at_top() {
            self.y += height;
        }
    }

    fn mark(&mut self, mark: Mark) {
        if let Some(page) = self.pages.last_mut() {
            page.push(mark);
        }
    }

    fn fill(&mut self, x: f32, y: f32, width: f32, height: f32, color: Rgb) {
        self.mark(Mark::Box { x, y, width, height, color });
    }

    /// Trozos de una misma letra. Lo que ninguna tiene se apunta y se quita.
    fn runs(&mut self, text: &str, span: &Span, style: Style) -> Vec<Run> {
        let face = match (span.code, span.bold || style.bold, span.italic) {
            (true, ..) => CODE,
            (_, bold, italic) => usize::from(bold) + 2 * usize::from(italic),
        };
        let size = if span.code { style.size * 0.9 } else { style.size };
        let color = if span.link.is_some() { LINK } else { style.color };
        let mut runs: Vec<Run> = Vec::new();
        for character in text.chars() {
            let character = match character {
                '✅' => '✔',
                '❌' => '✘',
                '\t' | '\u{a0}' | '\u{202f}' | '\u{2009}' => ' ',
                other => other,
            };
            // Selectores y uniones de emojis: no se ven por sí solos.
            if character.is_control() || matches!(character, '\u{200b}'..='\u{200f}' | '\u{fe00}'..='\u{fe0f}' | '\u{ad}') {
                continue;
            }
            let found = [face, SYMBOLS].into_iter().find_map(|face| glyph(face, character).map(|(_, width)| (face, width)));
            let Some((face, width)) = found else {
                self.missing.insert(character);
                continue;
            };
            match runs.last_mut() {
                Some(last) if last.face == face => {
                    last.text.push(character);
                    last.width += width * size;
                }
                _ => runs.push(Run {
                    text: character.into(),
                    face,
                    size,
                    color,
                    strike: span.strike,
                    link: span.link.clone(),
                    width: width * size,
                }),
            }
        }
        runs
    }

    /// Reparte el texto en líneas de como mucho `width` puntos.
    fn wrap(&mut self, spans: &[Span], style: Style, width: f32) -> Vec<Row> {
        let mut rows: Vec<Row> = vec![Vec::new()];
        let mut used = 0.0;
        // Una palabra puede juntar varios estilos: «**No**vedad».
        let mut word: Row = Vec::new();
        for span in spans {
            for (index, line) in span.text.split('\n').enumerate() {
                if index > 0 {
                    place(&mut rows, &mut used, &mut word, width);
                    rows.push(Vec::new());
                    used = 0.0;
                }
                for piece in line.split_inclusive(' ') {
                    let (text, space) = piece.strip_suffix(' ').map_or((piece, false), |text| (text, true));
                    word.extend(self.runs(text, span, style));
                    if space {
                        place(&mut rows, &mut used, &mut word, width);
                        let gap = self.runs(" ", &Span { code: span.code, link: span.link.clone(), strike: span.strike, ..Span::default() }, style);
                        used += gap.iter().map(|run| run.width).sum::<f32>();
                        if let Some(row) = rows.last_mut().filter(|row| !row.is_empty() || span.code) {
                            row.extend(gap);
                        } else {
                            used = 0.0;
                        }
                    }
                }
            }
        }
        place(&mut rows, &mut used, &mut word, width);
        rows
    }

    fn row(&mut self, row: Row, x: f32, y: f32) {
        let mut x = x;
        for run in join(row) {
            let width = run.width;
            if run.strike {
                self.fill(x, y - run.size * 0.28, width, 0.7, run.color);
            }
            if run.link.is_some() {
                self.fill(x, y + 1.5, width, 0.6, run.color);
            }
            self.mark(Mark::Text { x, y, run });
            x += width;
        }
    }

    /// Escribe un párrafo línea a línea, pasando de página cuando hace falta.
    fn paragraph(&mut self, spans: &[Span], style: Style, left: f32, bar: bool) {
        let height = style.size * SPACING;
        let rows = self.wrap(spans, style, self.width - 2.0 * MARGIN - left);
        for row in rows {
            self.need(height);
            if bar {
                self.fill(MARGIN + left - 12.0, self.y, 2.0, height, LINE);
            }
            self.row(row, MARGIN + left, self.y + style.size);
            self.y += height;
        }
    }

    fn block(&mut self, block: &Block, first: bool, next: Option<&Block>) {
        let normal = Style { size: TEXT, color: BLACK, bold: false };
        match block {
            Block::Heading { level, spans } => {
                let (size, before, after) = match (first, level) {
                    (true, 1) => (22.0, 0.0, 10.0),
                    (_, 1) => (16.0, 16.0, 5.0),
                    (_, 2) => (13.5, 13.0, 4.0),
                    (_, 3) => (12.0, 10.0, 3.0),
                    _ => (11.0, 9.0, 2.0),
                };
                let color = if *level > 3 { GREY } else { DARK };
                self.space(before);
                // Un título no se queda solo al final de una página.
                self.need(size * SPACING + 34.0);
                self.outline.push((*level, plain(spans), self.pages.len() - 1, self.y));
                self.paragraph(spans, Style { size, color, bold: true }, 0.0, false);
                self.y += after;
            }
            Block::Paragraph { spans, quote, indent } => {
                let left = STEP * f32::from(*indent) + if *quote { 14.0 } else { 0.0 };
                self.paragraph(spans, if *quote { Style { color: GREY, ..normal } } else { normal }, left, *quote);
                self.y += 8.0;
            }
            Block::Item { spans, level, number, .. } => {
                self.need(TEXT * SPACING);
                let mark = match number {
                    Some(number) => match level % 3 {
                        0 => format!("{number}."),
                        1 => format!("{}.", super::sheet::column_name((*number).clamp(1, 700) as u32 - 1).to_lowercase()),
                        _ => format!("{number})"),
                    },
                    None => ["•", "–", "▪"][usize::from(level % 3)].into(),
                };
                let left = STEP * f32::from(level + 1);
                let marker = self.runs(&mark, &Span::default(), normal);
                // «100.» necesita más sitio que la sangría.
                let width: f32 = marker.iter().map(|run| run.width).sum();
                self.row(marker, MARGIN + (left - STEP).min(left - width - 4.0).max(0.0), self.y + TEXT);
                self.paragraph(spans, normal, left, false);
                self.y += if matches!(next, Some(Block::Item { .. })) { 3.0 } else { 8.0 };
            }
            Block::Code(text) => {
                let span = Span { text: text.replace('\t', "    "), code: true, ..Span::default() };
                let style = Style { size: 10.0, ..normal };
                let width = self.width - 2.0 * MARGIN;
                let rows = self.wrap(&[span], style, width - 16.0);
                let height = 13.0;
                self.y += 2.0;
                let last = rows.len() - 1;
                for (index, row) in rows.into_iter().enumerate() {
                    self.need(height + 4.0);
                    let (above, below) = (if index == 0 { 4.0 } else { 0.0 }, if index == last { 5.0 } else { 0.0 });
                    self.fill(MARGIN, self.y - above, width, height + above + below, (0xf5, 0xf5, 0xf5));
                    self.row(row, MARGIN + 8.0, self.y + 9.5);
                    self.y += height;
                }
                self.y += 14.0;
            }
            Block::Table { align, rows } => self.table(align, rows),
            Block::Rule => {
                self.space(4.0);
                self.need(12.0);
                self.fill(MARGIN, self.y, self.width - 2.0 * MARGIN, 0.7, LINE);
                self.y += 12.0;
            }
            Block::PageBreak => self.new_page(),
        }
    }

    fn table(&mut self, align: &[Align], rows: &[Vec<Vec<Span>>]) {
        const PAD: f32 = 5.5;
        const SIZE: f32 = 10.0;
        let columns = rows.iter().map(Vec::len).max().unwrap_or(1).max(1);
        let total = self.width - 2.0 * MARGIN;
        // Las proporciones son las de Word, en sus vigésimas de punto.
        let widths: Vec<f32> = column_widths(rows, columns, total * 20.0).iter().map(|width| width / 20.0).collect();
        let style = Style { size: SIZE, color: BLACK, bold: false };
        let line = SIZE * SPACING;
        let mut laid: Vec<Vec<Vec<Row>>> = Vec::new();
        for (index, row) in rows.iter().enumerate() {
            let style = Style { bold: index == 0, ..style };
            let cells = widths
                .iter()
                .enumerate()
                .map(|(column, width)| self.wrap(row.get(column).map_or(&[][..], Vec::as_slice), style, width - 2.0 * PAD))
                .collect();
            laid.push(cells);
        }
        let height_of = |cells: &[Vec<Row>]| cells.iter().map(Vec::len).max().unwrap_or(1) as f32 * line + 2.0 * 3.5;
        let header = laid.first().cloned().unwrap_or_default();
        let header_height = height_of(&header);
        if let Some(second) = laid.get(1) {
            self.need(header_height + height_of(second).min(120.0));
        }
        for (index, cells) in laid.into_iter().enumerate() {
            let mut cells = cells;
            loop {
                let height = height_of(&cells);
                let room = self.bottom() - self.y;
                if height <= room {
                    self.table_row(&cells, &widths, align, height, index == 0, line, PAD);
                    break;
                }
                let top = if index > 0 && header_height < 150.0 { MARGIN + header_height } else { MARGIN };
                if self.y > top + 1.0 {
                    self.new_page();
                    // La cabecera se repite para no perder de vista las columnas.
                    if index > 0 && header_height < 150.0 {
                        self.table_row(&header, &widths, align, header_height, true, line, PAD);
                    }
                    continue;
                }
                // Una fila más alta que la página se parte.
                let fit = (((room - 7.0) / line).floor() as usize).max(1);
                let rest = cells.iter_mut().map(|cell| cell.split_off(fit.min(cell.len()))).collect();
                self.table_row(&cells, &widths, align, height_of(&cells), index == 0, line, PAD);
                cells = rest;
            }
        }
        self.y += 12.0;
    }

    #[allow(clippy::too_many_arguments)]
    fn table_row(&mut self, cells: &[Vec<Row>], widths: &[f32], align: &[Align], height: f32, header: bool, line: f32, pad: f32) {
        let total: f32 = widths.iter().sum();
        let top = self.y;
        if header {
            self.fill(MARGIN, top, total, height, (0xe7, 0xec, 0xf4));
        }
        self.fill(MARGIN, top, total, 0.5, LINE);
        self.fill(MARGIN, top + height, total, 0.5, LINE);
        let mut x = MARGIN;
        self.fill(x, top, 0.5, height, LINE);
        for (column, width) in widths.iter().enumerate() {
            for (index, row) in cells.get(column).into_iter().flatten().enumerate() {
                let mut row = row.clone();
                // El espacio del final descuadraría lo alineado a la derecha.
                while row.last().is_some_and(|run| run.text.trim().is_empty()) {
                    row.pop();
                }
                let used: f32 = row.iter().map(|run| run.width).sum();
                let shift = match align.get(column) {
                    Some(Align::Right) => width - 2.0 * pad - used,
                    Some(Align::Center) => (width - 2.0 * pad - used) / 2.0,
                    _ => 0.0,
                };
                self.row(row, x + pad + shift.max(0.0), top + 3.5 + 10.0 + index as f32 * line);
            }
            x += width;
            self.fill(x, top, 0.5, height, LINE);
        }
        self.y += height;
    }
}

/// Coloca una palabra en la línea actual, en una nueva o partida si no cabe
/// ni sola.
fn place(rows: &mut Vec<Row>, used: &mut f32, word: &mut Row, width: f32) {
    let size: f32 = word.iter().map(|run| run.width).sum();
    if *used > 0.0 && *used + size > width {
        rows.push(Vec::new());
        *used = 0.0;
    }
    for run in std::mem::take(word) {
        if *used + run.width <= width + 0.01 {
            *used += run.width;
            if let Some(row) = rows.last_mut() {
                row.push(run);
            }
            continue;
        }
        for character in run.text.chars() {
            let advance = glyph(run.face, character).map_or(0.0, |(_, width)| width) * run.size;
            if *used + advance > width && *used > 0.0 {
                rows.push(Vec::new());
                *used = 0.0;
            }
            *used += advance;
            if let Some(row) = rows.last_mut() {
                row.push(Run { text: character.into(), width: advance, ..run.clone() });
            }
        }
    }
}

/// Junta los trozos iguales: el PDF queda más pequeño y su texto se copia bien.
fn join(row: Row) -> Row {
    let mut out: Row = Vec::new();
    for run in row {
        match out.last_mut() {
            Some(last)
                if (last.face, last.size, last.color, last.strike, &last.link)
                    == (run.face, run.size, run.color, run.strike, &run.link) =>
            {
                last.text.push_str(&run.text);
                last.width += run.width;
            }
            _ => out.push(run),
        }
    }
    out
}

fn fill((red, green, blue): Rgb) -> Option<Fill> {
    Some(Fill { paint: rgb::Color::new(red, green, blue).into(), ..Fill::default() })
}

/// El PDF y los caracteres que no se han podido escribir.
pub fn create(content: &str, title: &str, landscape: bool) -> Result<(Vec<u8>, Vec<char>)> {
    let blocks = markdown::parse(content);
    if blocks.is_empty() {
        bail!("El documento está vacío.");
    }
    let (width, height) = if landscape { (841.89, 595.28) } else { (595.28, 841.89) };
    let mut layout = Layout {
        width,
        height,
        pages: vec![Vec::new()],
        y: MARGIN,
        outline: Vec::new(),
        missing: BTreeSet::new(),
    };
    for (index, block) in blocks.iter().enumerate() {
        layout.block(block, index == 0, blocks.get(index + 1));
    }
    let count = layout.pages.len();
    if count > 1 {
        let style = Style { size: 9.0, color: GREY, bold: false };
        for page in 0..count {
            let runs = layout.runs(&format!("{} / {count}", page + 1), &Span::default(), style);
            let used: f32 = runs.iter().map(|run| run.width).sum();
            let mut x = width - MARGIN - used;
            for run in runs {
                let advance = run.width;
                layout.pages[page].push(Mark::Text { x, y: height - 36.0, run });
                x += advance;
            }
        }
    }
    let bytes = draw(&layout, title)?;
    Ok((bytes, layout.missing.into_iter().collect()))
}

fn draw(layout: &Layout, title: &str) -> Result<Vec<u8>> {
    let fonts = FONTS
        .iter()
        .map(|data| Font::new((*data).into(), 0).context("falta una letra de la aplicación"))
        .collect::<Result<Vec<_>>>()?;
    let mut document = Document::new();
    document.set_metadata(Metadata::new().title(title.into()).creator("Nova".into()));
    for marks in &layout.pages {
        let settings = PageSettings::from_wh(layout.width, layout.height).context("tamaño de página no válido")?;
        let mut page = document.start_page_with(settings);
        let mut links = Vec::new();
        let mut surface = page.surface();
        for mark in marks {
            match mark {
                Mark::Box { x, y, width, height, color } => {
                    let mut path = PathBuilder::new();
                    if let Some(rect) = Rect::from_xywh(*x, *y, *width, *height) {
                        path.push_rect(rect);
                    }
                    if let Some(path) = path.finish() {
                        surface.set_fill(fill(*color));
                        surface.draw_path(&path);
                    }
                }
                Mark::Text { x, y, run } => {
                    let glyphs: Vec<KrillaGlyph> = run
                        .text
                        .char_indices()
                        .filter_map(|(at, character)| {
                            let (id, advance) = glyph(run.face, character)?;
                            let range = at..at + character.len_utf8();
                            Some(KrillaGlyph::new(GlyphId::new(id), advance, 0.0, 0.0, 0.0, range, None))
                        })
                        .collect();
                    surface.set_fill(fill(run.color));
                    surface.draw_glyphs(Point::from_xy(*x, *y), &glyphs, fonts[run.face].clone(), &run.text, run.size, false);
                    if let Some(link) = run.link.as_ref().filter(|link| link.contains(':')) {
                        links.extend(Rect::from_xywh(*x, y - run.size, run.width, run.size * 1.3).map(|rect| (rect, link)));
                    }
                }
            }
        }
        surface.finish();
        for (rect, link) in links {
            let target = Target::Action(LinkAction::new(link.clone()).into());
            page.add_annotation(Annotation::new_link(LinkAnnotation::new(rect, target), None));
        }
        page.finish();
    }
    let mut outline = Outline::new();
    let mut place = 0;
    while place < layout.outline.len() {
        let (node, next) = outline_node(&layout.outline, place);
        outline.push_child(node);
        place = next;
    }
    document.set_outline(outline);
    document.finish().map_err(|error| anyhow!("no se pudo crear el PDF: {error}"))
}

/// Un título con todos los de nivel inferior que lo siguen.
fn outline_node(titles: &[(u8, String, usize, f32)], at: usize) -> (OutlineNode, usize) {
    let (level, text, page, y) = &titles[at];
    let mut node = OutlineNode::new(text.clone(), XyzDestination::new(*page, Point::from_xy(MARGIN, *y)));
    let mut next = at + 1;
    while next < titles.len() && titles[next].0 > *level {
        let (child, after) = outline_node(titles, next);
        node.push_child(child);
        next = after;
    }
    (node, next)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(content: &str) -> (String, usize) {
        let (bytes, _) = create(content, "Prueba", false).unwrap();
        let pages = pdf_extract::extract_text_from_mem_by_pages(&bytes).unwrap();
        // El extractor duplica algunos espacios.
        let words: Vec<&str> = pages.iter().flat_map(|page| page.split_whitespace()).collect();
        (words.join(" "), pages.len())
    }

    #[test]
    fn the_text_can_be_read_back() {
        let (text, pages) = text("# Año nuevo\n\nPagar **1.250 €** a [Íñigo](https://a.es) → ✓\n\n- uno\n\n| Mes | Total |\n|---|--:|\n| Enero | 5 |");
        for part in ["Año nuevo", "Pagar 1.250 € a Íñigo → ✓", "uno", "Enero"] {
            assert!(text.contains(part), "{part}: {text}");
        }
        assert_eq!(pages, 1);
    }

    #[test]
    fn long_documents_have_numbered_pages_and_repeat_the_header() {
        let rows: String = (0..120).map(|row| format!("| fila {row} | {} |\n", "texto ".repeat(12))).collect();
        let (text, pages) = text(&format!("| Cabecera | B |\n|---|---|\n{rows}"));
        assert!(pages > 2);
        assert_eq!(text.matches("Cabecera").count(), pages);
        assert!(text.contains(&format!("{pages} / {pages}")) && text.contains("fila 119"));
    }

    #[test]
    fn nothing_is_too_big_to_fit() {
        let huge = "palabra ".repeat(6_000);
        let (text, pages) = text(&format!("{}\n\n| a |\n|---|\n| {huge} fin |\n", "x".repeat(400)));
        assert!(pages > 5 && text.contains("fin"));
        create(&format!("|{}\n|{}\n", " muy ancha |".repeat(40), "---|".repeat(40)), "t", true).unwrap();
        create("```\n```\n\n- \n\n> ", "t", false).unwrap();
    }

    #[test]
    fn what_cannot_be_written_is_reported() {
        let (_, missing) = create("Fiesta 🎉 ✅ ⚠️ 日本", "t", false).unwrap();
        assert!(missing.contains(&'🎉') && missing.contains(&'日'), "{missing:?}");
        assert!(!missing.contains(&'✅') && !missing.contains(&'⚠'), "{missing:?}");
    }
}

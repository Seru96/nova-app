//! Markdown convertido en una lista plana de bloques, que es lo que necesitan
//! tanto Word como el PDF.

use pulldown_cmark::{Alignment, Event, HeadingLevel, Options, Parser, Tag, TagEnd};

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Span {
    pub text: String,
    pub bold: bool,
    pub italic: bool,
    pub strike: bool,
    pub code: bool,
    pub link: Option<String>,
}

pub type Spans = Vec<Span>;

#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Heading { level: u8, spans: Spans },
    /// `indent` son los niveles de lista dentro de los que está.
    Paragraph { spans: Spans, quote: bool, indent: u8 },
    /// `list` distingue unas listas de otras; `number` falta en las de puntos.
    Item { spans: Spans, level: u8, list: usize, number: Option<u64> },
    Code(String),
    Table { align: Vec<Align>, rows: Vec<Vec<Spans>> },
    Rule,
    PageBreak,
}

/// Se escribe en su propia línea para empezar página.
const PAGE_BREAK: &str = "\\newpage";

#[derive(Default)]
struct Builder {
    blocks: Vec<Block>,
    spans: Spans,
    style: Span,
    links: Vec<String>,
    bold: u32,
    italic: u32,
    quote: u32,
    lists: Vec<(usize, Option<u64>)>,
    list_count: usize,
    /// Falta escribir la marca del elemento de lista actual.
    marker: bool,
    heading: Option<u8>,
    code: Option<String>,
    table: Option<(Vec<Align>, Vec<Vec<Spans>>)>,
}

impl Builder {
    fn text(&mut self, text: &str, code: bool) {
        let span = Span {
            text: text.into(),
            bold: self.bold > 0,
            italic: self.italic > 0,
            strike: self.style.strike,
            code,
            link: self.links.last().cloned(),
        };
        match self.spans.last_mut() {
            Some(last) if same_style(last, &span) => last.text.push_str(text),
            _ => self.spans.push(span),
        }
    }

    /// Cierra el párrafo en curso, si hay algo escrito.
    fn flush(&mut self) {
        let mut spans = std::mem::take(&mut self.spans);
        if let Some(level) = self.heading.take() {
            self.blocks.push(Block::Heading { level, spans });
            return;
        }
        trim(&mut spans);
        if spans.is_empty() && !self.marker {
            return;
        }
        if plain(&spans).trim() == PAGE_BREAK {
            self.blocks.push(Block::PageBreak);
            return;
        }
        let depth = self.lists.len();
        if self.marker && depth > 0 {
            self.marker = false;
            let (list, number) = &mut self.lists[depth - 1];
            self.blocks.push(Block::Item { spans, level: (depth - 1).min(8) as u8, list: *list, number: *number });
            if let Some(number) = number {
                *number += 1;
            }
        } else {
            self.blocks.push(Block::Paragraph { spans, quote: self.quote > 0, indent: depth.min(8) as u8 });
        }
    }
}

fn same_style(a: &Span, b: &Span) -> bool {
    (a.bold, a.italic, a.strike, a.code, &a.link) == (b.bold, b.italic, b.strike, b.code, &b.link)
}

fn trim(spans: &mut Spans) {
    if let Some(first) = spans.first_mut() {
        first.text = first.text.trim_start().into();
    }
    if let Some(last) = spans.last_mut() {
        last.text = last.text.trim_end().into();
    }
    spans.retain(|span| !span.text.is_empty());
}

pub fn plain(spans: &[Span]) -> String {
    spans.iter().map(|span| span.text.as_str()).collect()
}

/// Texto de una línea de Markdown sin sus marcas.
pub fn strip(text: &str) -> String {
    let blocks = parse(text);
    blocks
        .iter()
        .filter_map(|block| match block {
            Block::Heading { spans, .. } | Block::Paragraph { spans, .. } | Block::Item { spans, .. } => Some(plain(spans)),
            Block::Table { rows, .. } => Some(rows.iter().flatten().map(|cell| plain(cell)).collect::<Vec<_>>().join("\t")),
            Block::Code(text) => Some(text.clone()),
            Block::Rule | Block::PageBreak => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

/// Los modelos escriben la tabla pegada al párrafo anterior, y así no lo es.
fn separate_tables(text: &str) -> String {
    let mut out = String::with_capacity(text.len() + 16);
    let mut before = "";
    let mut fenced = false;
    for line in text.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with("```") || trimmed.starts_with("~~~") {
            fenced = !fenced;
        }
        if !fenced && trimmed.starts_with('|') && !before.is_empty() && !before.starts_with(['|', '>', '-', '*']) {
            out.push('\n');
        }
        out.push_str(line);
        out.push('\n');
        before = trimmed;
    }
    out
}

pub fn parse(text: &str) -> Vec<Block> {
    let text = separate_tables(text);
    let options = Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut b = Builder::default();
    for event in Parser::new_ext(&text, options) {
        match event {
            Event::Start(tag) => match tag {
                Tag::Paragraph | Tag::HtmlBlock => {}
                Tag::Heading { level, .. } => {
                    b.flush();
                    b.heading = Some(match level {
                        HeadingLevel::H1 => 1,
                        HeadingLevel::H2 => 2,
                        HeadingLevel::H3 => 3,
                        _ => 4,
                    });
                }
                Tag::BlockQuote(_) => {
                    b.flush();
                    b.quote += 1;
                }
                Tag::CodeBlock(_) => {
                    b.flush();
                    b.code = Some(String::new());
                }
                Tag::List(start) => {
                    // El texto del elemento que la contiene va antes que ella.
                    if !b.spans.is_empty() || b.marker {
                        b.flush();
                    }
                    b.list_count += 1;
                    let list = b.list_count;
                    b.lists.push((list, start));
                }
                Tag::Item => b.marker = true,
                Tag::Table(align) => {
                    b.flush();
                    let align = align
                        .into_iter()
                        .map(|align| match align {
                            Alignment::Center => Align::Center,
                            Alignment::Right => Align::Right,
                            _ => Align::Left,
                        })
                        .collect();
                    b.table = Some((align, Vec::new()));
                }
                Tag::TableHead | Tag::TableRow => {
                    if let Some((_, rows)) = &mut b.table {
                        rows.push(Vec::new());
                    }
                }
                Tag::Strong => b.bold += 1,
                Tag::Emphasis => b.italic += 1,
                Tag::Strikethrough => b.style.strike = true,
                Tag::Link { dest_url, .. } => b.links.push(dest_url.to_string()),
                _ => {}
            },
            Event::End(tag) => match tag {
                TagEnd::Paragraph | TagEnd::Heading(_) | TagEnd::HtmlBlock => b.flush(),
                TagEnd::Item => {
                    b.flush();
                    b.marker = false;
                }
                TagEnd::BlockQuote(_) => {
                    b.flush();
                    b.quote = b.quote.saturating_sub(1);
                }
                TagEnd::CodeBlock => {
                    if let Some(code) = b.code.take() {
                        b.blocks.push(Block::Code(code.trim_end_matches('\n').into()));
                    }
                }
                TagEnd::List(_) => {
                    b.lists.pop();
                }
                TagEnd::TableCell => {
                    let mut cell = std::mem::take(&mut b.spans);
                    trim(&mut cell);
                    if let Some(row) = b.table.as_mut().and_then(|(_, rows)| rows.last_mut()) {
                        row.push(cell);
                    }
                }
                TagEnd::Table => {
                    if let Some((align, rows)) = b.table.take() {
                        b.blocks.push(Block::Table { align, rows });
                    }
                }
                TagEnd::Strong => b.bold = b.bold.saturating_sub(1),
                TagEnd::Emphasis => b.italic = b.italic.saturating_sub(1),
                TagEnd::Strikethrough => b.style.strike = false,
                TagEnd::Link => {
                    b.links.pop();
                }
                _ => {}
            },
            Event::Text(text) => match &mut b.code {
                Some(code) => code.push_str(&text),
                None => b.text(&text, false),
            },
            Event::Code(text) => b.text(&text, true),
            Event::SoftBreak => b.text(" ", false),
            Event::HardBreak => b.text("\n", false),
            Event::Html(html) | Event::InlineHtml(html) => {
                if html.trim().to_lowercase().starts_with("<br") {
                    b.text("\n", false);
                }
            }
            Event::Rule => {
                b.flush();
                b.blocks.push(Block::Rule);
            }
            Event::TaskListMarker(done) => b.text(if done { "☑ " } else { "☐ " }, false),
            _ => {}
        }
    }
    b.flush();
    b.blocks
}

/// Primer título, para las propiedades del documento.
pub fn title(blocks: &[Block]) -> Option<String> {
    blocks.iter().find_map(|block| match block {
        Block::Heading { spans, .. } => Some(plain(spans)),
        _ => None,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn span(text: &str) -> Span {
        Span { text: text.into(), ..Span::default() }
    }

    #[test]
    fn blocks_keep_their_format() {
        let blocks = parse("# Uno\n\nHola **a *todos*** y `x`\n\n> cita\n\n---\n\n\\newpage\n\n```\na\n b\n```");
        assert_eq!(blocks[0], Block::Heading { level: 1, spans: vec![span("Uno")] });
        let Block::Paragraph { spans, .. } = &blocks[1] else { panic!() };
        assert_eq!(spans[1], Span { bold: true, ..span("a ") });
        assert_eq!(spans[2], Span { bold: true, italic: true, ..span("todos") });
        assert!(spans[4].code);
        assert_eq!(blocks[2], Block::Paragraph { spans: vec![span("cita")], quote: true, indent: 0 });
        assert_eq!(blocks[3..], [Block::Rule, Block::PageBreak, Block::Code("a\n b".into())]);
    }

    #[test]
    fn lists_know_their_level_and_number() {
        let items: Vec<_> = parse("3. a\n   - b\n4. c\n\n   más\n\n- [x] d")
            .into_iter()
            .map(|block| match block {
                Block::Item { spans, level, list, number } => (plain(&spans), level, list, number),
                Block::Paragraph { spans, indent, .. } => (plain(&spans), indent, 0, None),
                other => panic!("{other:?}"),
            })
            .collect();
        let expected = [("a", 0, 1, Some(3)), ("b", 1, 2, None), ("c", 0, 1, Some(4)), ("más", 1, 0, None), ("☑ d", 0, 3, None)];
        assert_eq!(items, expected.map(|(text, level, list, number)| (text.to_string(), level, list, number)));
    }

    #[test]
    fn tables_are_found_even_without_a_blank_line() {
        let blocks = parse("Gastos:\n| A | B |\n|---|--:|\n| uno<br>dos | **2** |");
        let Block::Table { align, rows } = &blocks[1] else { panic!("{blocks:?}") };
        assert_eq!(align, &[Align::Left, Align::Right]);
        assert_eq!(plain(&rows[1][0]), "uno\ndos");
        assert!(rows[1][1][0].bold);
    }

    #[test]
    fn marks_are_stripped() {
        assert_eq!(strip("## Hola **mundo**"), "Hola mundo");
        assert_eq!(strip("- [web](https://a.es)"), "web");
    }
}

//! Crear, cambiar y leer documentos de Word, Excel y PDF sin tener Office.

pub mod book;
pub mod calc;
pub mod compose;
pub mod markdown;
pub mod pdf;
pub mod sheet;
pub mod word;
pub mod xml;

use anyhow::{bail, Context, Result};
use std::io::{Cursor, Read, Write};
use xml::{Document, Element};

/// Un archivo comprimido pequeño puede esconder uno enorme.
const MAX_UNPACKED: u64 = 300_000_000;
const MAX_PARTS: usize = 10_000;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Format {
    Word,
    Pdf,
    Sheet,
}

/// Un archivo hecho y lo que conviene saber de él.
pub struct Made {
    pub bytes: Vec<u8>,
    pub notes: Vec<String>,
}

impl Format {
    pub fn parse(extension: &str) -> Option<Self> {
        Some(match extension.to_lowercase().as_str() {
            "docx" => Self::Word,
            "pdf" => Self::Pdf,
            "xlsx" | "xlsm" => Self::Sheet,
            _ => return None,
        })
    }

    pub fn extension(self) -> &'static str {
        match self {
            Self::Word => "docx",
            Self::Pdf => "pdf",
            Self::Sheet => "xlsx",
        }
    }

    /// Convierte Markdown en un archivo. De Excel solo se usan las tablas.
    pub fn render(self, content: &str, title: &str, landscape: bool) -> Result<Made> {
        Ok(match self {
            Self::Word => Made { bytes: compose::create(content, title, landscape)?, notes: Vec::new() },
            Self::Pdf => {
                let (bytes, missing) = pdf::create(content, title, landscape)?;
                let list: String = missing.iter().take(20).map(|character| format!(" {character}")).collect();
                let notes = if missing.is_empty() {
                    Vec::new()
                } else {
                    vec![format!("El PDF no puede llevar estos símbolos y se han quitado:{list}. En Word sí se verían.")]
                };
                Made { bytes, notes }
            }
            Self::Sheet => book::from_markdown(content, title)?,
        })
    }
}

/// Un documento de Office es un ZIP con piezas XML dentro.
#[derive(Default)]
pub struct Package {
    parts: Vec<(String, Vec<u8>)>,
}

impl Package {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn open(bytes: &[u8]) -> Result<Self> {
        // Los cifrados y los de Office 97 no son un ZIP, sino un archivo OLE.
        if bytes.starts_with(&[0xd0, 0xcf, 0x11, 0xe0]) {
            bail!("El documento está protegido con contraseña o es de un formato antiguo de Office (.doc o .xls).");
        }
        let damaged = "El documento está dañado o no es de Office.";
        let mut archive = zip::ZipArchive::new(Cursor::new(bytes)).context(damaged)?;
        if archive.len() > MAX_PARTS {
            bail!("El documento tiene demasiadas piezas.");
        }
        let mut parts = Vec::new();
        let mut left = MAX_UNPACKED;
        for index in 0..archive.len() {
            let mut file = archive.by_index(index).context(damaged)?;
            if file.is_dir() {
                continue;
            }
            let mut content = Vec::new();
            // Se mide lo que sale de verdad, no lo que el archivo dice que ocupa.
            file.by_ref().take(left + 1).read_to_end(&mut content).context(damaged)?;
            left = left
                .checked_sub(content.len() as u64)
                .context("El documento ocupa demasiado al descomprimirlo.")?;
            parts.push((file.name().context(damaged)?.trim_start_matches('/').to_string(), content));
        }
        Ok(Self { parts })
    }

    pub fn part(&self, name: &str) -> Option<&[u8]> {
        self.parts.iter().find(|(known, _)| known.eq_ignore_ascii_case(name)).map(|(_, content)| content.as_slice())
    }

    pub fn names(&self) -> impl Iterator<Item = &str> {
        self.parts.iter().map(|(name, _)| name.as_str())
    }

    pub fn xml(&self, name: &str) -> Result<Option<Document>> {
        self.part(name).map(|content| Document::parse(content).with_context(|| format!("«{name}» no se entiende"))).transpose()
    }

    pub fn put(&mut self, name: &str, content: Vec<u8>) {
        match self.parts.iter_mut().find(|(known, _)| known.eq_ignore_ascii_case(name)) {
            Some((_, old)) => *old = content,
            None => self.parts.push((name.into(), content)),
        }
    }

    pub fn remove(&mut self, name: &str) {
        self.parts.retain(|(known, _)| !known.eq_ignore_ascii_case(name));
    }

    pub fn to_bytes(&self) -> Result<Vec<u8>> {
        let mut archive = zip::ZipWriter::new(Cursor::new(Vec::new()));
        let options = zip::write::SimpleFileOptions::default();
        for (name, content) in &self.parts {
            archive.start_file(name.as_str(), options)?;
            archive.write_all(content)?;
        }
        Ok(archive.finish()?.into_inner())
    }

    /// Archivo de relaciones de una pieza: `word/_rels/document.xml.rels`.
    fn relations_of(part: &str) -> String {
        let (folder, name) = part.rsplit_once('/').unwrap_or(("", part));
        format!("{folder}/_rels/{name}.rels").trim_start_matches('/').to_string()
    }

    /// Identificador, tipo y destino, con la ruta ya resuelta si es interno.
    pub fn relations(&self, part: &str) -> Result<Vec<(String, String, String)>> {
        let Some(document) = self.xml(&Self::relations_of(part))? else { return Ok(Vec::new()) };
        let folder = part.rsplit_once('/').map_or("", |(folder, _)| folder);
        Ok(document
            .root
            .elements()
            .filter_map(|relation| {
                let target = relation.attribute("Target")?;
                let external = relation.attribute("TargetMode").is_some_and(|mode| mode == "External");
                let target = if external { target } else { join(folder, &target) };
                Some((relation.attribute("Id")?, relation.attribute("Type")?, target))
            })
            .collect())
    }

    /// Añade una relación y devuelve su identificador.
    pub fn relate(&mut self, part: &str, kind: &str, target: &str, external: bool) -> Result<String> {
        let file = Self::relations_of(part);
        let mut document = self
            .xml(&file)?
            .unwrap_or_else(|| Document::new(Element::new("Relationships").with("xmlns", RELATIONS)));
        let used: Vec<String> = document.root.elements().filter_map(|relation| relation.attribute("Id")).collect();
        let id = (1..).map(|number| format!("rId{number}")).find(|id| !used.contains(id)).context("sin identificadores")?;
        let mut relation = Element::new("Relationship")
            .with("Id", &id)
            .with("Type", if kind.contains('/') { kind.to_string() } else { format!("{OFFICE_RELATIONS}/{kind}") })
            .with("Target", target);
        if external {
            relation.set("TargetMode", "External");
        }
        document.root.children.push(xml::Node::Element(relation));
        self.put(&file, document.to_bytes());
        Ok(id)
    }

    pub fn unrelate(&mut self, part: &str, id: &str) -> Result<()> {
        let file = Self::relations_of(part);
        if let Some(mut document) = self.xml(&file)? {
            document.root.children.retain(
                |node| !matches!(node, xml::Node::Element(relation) if relation.attribute("Id").as_deref() == Some(id)),
            );
            self.put(&file, document.to_bytes());
        }
        Ok(())
    }

    pub fn undeclare(&mut self, part: &str) -> Result<()> {
        if let Some(mut types) = self.xml(TYPES)? {
            let name = format!("/{part}");
            types.root.children.retain(
                |node| !matches!(node, xml::Node::Element(item) if item.attribute("PartName").as_deref() == Some(&name)),
            );
            self.put(TYPES, types.to_bytes());
        }
        Ok(())
    }

    /// Declara el tipo de una pieza nueva.
    pub fn declare(&mut self, part: &str, kind: &str) -> Result<()> {
        let mut types = self.xml(TYPES)?.context("al documento le falta la lista de tipos")?;
        let name = format!("/{part}");
        if !types.root.elements().any(|item| item.attribute("PartName").as_deref() == Some(&name)) {
            let item = Element::new("Override").with("PartName", &name).with("ContentType", kind);
            types.root.children.push(xml::Node::Element(item));
            self.put(TYPES, types.to_bytes());
        }
        Ok(())
    }
}

const TYPES: &str = "[Content_Types].xml";
const RELATIONS: &str = "http://schemas.openxmlformats.org/package/2006/relationships";
pub const OFFICE_RELATIONS: &str = "http://schemas.openxmlformats.org/officeDocument/2006/relationships";

/// Principio de un texto, para citarlo en un mensaje.
fn shorten(text: &str) -> String {
    let text = text.trim();
    if text.chars().count() <= 80 {
        return text.into();
    }
    format!("{}…", text.chars().take(80).collect::<String>())
}

fn join(folder: &str, target: &str) -> String {
    if let Some(absolute) = target.strip_prefix('/') {
        return absolute.into();
    }
    let mut path: Vec<&str> = folder.split('/').filter(|part| !part.is_empty()).collect();
    for part in target.split('/') {
        match part {
            ".." => {
                path.pop();
            }
            "." | "" => {}
            name => path.push(name),
        }
    }
    path.join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn relations_are_resolved_and_added() {
        let mut package = Package::new();
        assert_eq!(package.relate("word/document.xml", "header", "header1.xml", false).unwrap(), "rId1");
        assert_eq!(package.relate("word/document.xml", "hyperlink", "https://a.es/?a=1&b=2", true).unwrap(), "rId2");
        let package = Package::open(&package.to_bytes().unwrap()).unwrap();
        let relations = package.relations("word/document.xml").unwrap();
        assert_eq!(relations[0].2, "word/header1.xml");
        assert_eq!(relations[1].2, "https://a.es/?a=1&b=2");
        assert_eq!(join("xl/worksheets", "../charts/chart1.xml"), "xl/charts/chart1.xml");
    }

    #[test]
    fn protected_and_broken_files_say_so() {
        let error = |bytes: &[u8]| Package::open(bytes).err().unwrap().to_string();
        assert!(error(&[0xd0, 0xcf, 0x11, 0xe0, 0, 0]).contains("contraseña"));
        assert!(error(b"nada").contains("dañado"));
    }
}

//! Texto de los documentos del usuario que no son texto plano.

use anyhow::{bail, Context, Result};
use std::fs::File;
use std::io::Read;
use std::path::Path;

pub const MAX_DOCUMENT_BYTES: u64 = 40_000_000;
/// Un archivo comprimido pequeño puede esconder uno enorme.
const MAX_UNPACKED: u64 = 60_000_000;

/// `None` si no es un formato que se sepa leer.
pub async fn read(path: &Path) -> Option<Result<String>> {
    let reader: fn(&Path) -> Result<String> = match path.extension()?.to_string_lossy().to_lowercase().as_str() {
        "pdf" => read_pdf,
        "docx" => read_docx,
        _ => return None,
    };
    let path = path.to_path_buf();
    // Un documento roto puede hacer fallar la biblioteca: aquí no pasa nada.
    let read = tokio::task::spawn_blocking(move || {
        if std::fs::metadata(&path)?.len() > MAX_DOCUMENT_BYTES {
            bail!("El documento es demasiado grande.");
        }
        reader(&path)
    });
    Some(match read.await {
        Ok(text) => text,
        Err(_) => Err(anyhow::anyhow!("El documento está dañado o usa un formato que no se puede leer.")),
    })
}

fn read_pdf(path: &Path) -> Result<String> {
    let text = pdf_extract::extract_text(path).context("no se pudo leer el PDF")?;
    if text.trim().is_empty() {
        bail!("El PDF no contiene texto: seguramente son páginas escaneadas.");
    }
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.dedup_by(|a, b| a.is_empty() && b.is_empty());
    Ok(lines.join("\n").trim().to_string())
}

fn read_docx(path: &Path) -> Result<String> {
    let mut archive = zip::ZipArchive::new(File::open(path)?).context("no se pudo leer el documento de Word")?;
    let mut xml = String::new();
    archive
        .by_name("word/document.xml")
        .context("no es un documento de Word válido")?
        .take(MAX_UNPACKED)
        .read_to_string(&mut xml)?;
    Ok(docx_text(&xml))
}

fn docx_text(xml: &str) -> String {
    let mut text = String::new();
    let mut inside = false;
    for piece in xml.split('<').skip(1) {
        let Some((tag, content)) = piece.split_once('>') else { continue };
        match tag.split([' ', '/']).next().unwrap_or_default() {
            "w:t" => inside = !tag.ends_with('/'),
            "w:tab" => text.push('\t'),
            "w:br" => text.push('\n'),
            "" => match tag {
                "/w:t" => inside = false,
                "/w:p" => text.push('\n'),
                "/w:tc" => text.push('\t'),
                _ => {}
            },
            _ => {}
        }
        if inside {
            text.push_str(&crate::email::decode_entities(content));
        }
    }
    text.trim().to_string()
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Write;

    #[tokio::test]
    async fn word_documents_become_text() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("carta.docx");
        let mut archive = zip::ZipWriter::new(File::create(&path).unwrap());
        archive.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        archive
            .write_all(
                "<w:document><w:p><w:pPr><w:tabs/></w:pPr><w:r><w:t>Hola &amp; adiós</w:t></w:r></w:p>\
                 <w:p><w:r><w:t xml:space=\"preserve\">Año </w:t><w:tab/><w:t>2026</w:t></w:r></w:p></w:document>"
                    .as_bytes(),
            )
            .unwrap();
        archive.finish().unwrap();
        assert_eq!(read(&path).await.unwrap().unwrap(), "Hola & adiós\nAño \t2026");
    }

    #[tokio::test]
    async fn broken_documents_are_an_error_and_other_files_are_ignored() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["roto.pdf", "roto.docx"] {
            let path = folder.path().join(name);
            std::fs::write(&path, "nada").unwrap();
            assert!(read(&path).await.unwrap().is_err(), "{name}");
        }
        assert!(read(&folder.path().join("notas.txt")).await.is_none());
    }

    #[tokio::test]
    async fn pdf_text_is_read() {
        let body = "BT /F1 24 Tf 72 700 Td (Factura de prueba) Tj ET";
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>".to_string(),
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>".into(),
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 612 792] /Contents 4 0 R \
             /Resources << /Font << /F1 5 0 R >> >> >>"
                .into(),
            format!("<< /Length {} >>\nstream\n{body}\nendstream", body.len()),
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /Encoding /WinAnsiEncoding >>".into(),
        ];
        let mut pdf = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (index, object) in objects.iter().enumerate() {
            offsets.push(pdf.len());
            pdf.push_str(&format!("{} 0 obj\n{object}\nendobj\n", index + 1));
        }
        let start = pdf.len();
        pdf.push_str("xref\n0 6\n0000000000 65535 f \n");
        for offset in offsets {
            pdf.push_str(&format!("{offset:010} 00000 n \n"));
        }
        pdf.push_str(&format!("trailer\n<< /Size 6 /Root 1 0 R >>\nstartxref\n{start}\n%%EOF"));
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("factura.pdf");
        std::fs::write(&path, pdf).unwrap();
        assert!(read(&path).await.unwrap().unwrap().contains("Factura de prueba"));
    }
}

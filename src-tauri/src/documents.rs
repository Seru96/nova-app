//! Texto de los documentos del usuario que no son texto plano.

use crate::office::{sheet, word};
use anyhow::{bail, Context, Result};
use std::path::Path;

pub const MAX_DOCUMENT_BYTES: u64 = 40_000_000;
const DAMAGED: &str = "El documento está dañado o usa un formato que no se puede leer.";

type ReadText = fn(&[u8]) -> Result<String>;

fn reader(name: &Path) -> Option<ReadText> {
    Some(match name.extension()?.to_string_lossy().to_lowercase().as_str() {
        "pdf" => read_pdf,
        "docx" => word::read,
        "xlsx" | "xlsm" => sheet::read,
        _ => return None,
    })
}

/// Texto del documento en Markdown, o `None` si no es un formato que se sepa
/// leer. Los errores son frases que se pueden enseñar al usuario.
pub async fn read(path: &Path) -> Option<Result<String>> {
    let reader = reader(path)?;
    let path = path.to_path_buf();
    Some(
        run(move || {
            if std::fs::metadata(&path).context("No se encuentra el documento.")?.len() > MAX_DOCUMENT_BYTES {
                bail!("El documento es demasiado grande.");
            }
            reader(&std::fs::read(&path).context("No se puede abrir el documento.")?)
        })
        .await,
    )
}

/// Igual que [`read`], para un documento que no está en el disco. El nombre
/// solo sirve para saber el formato.
pub async fn read_bytes(name: &str, bytes: Vec<u8>) -> Option<Result<String>> {
    let reader = reader(Path::new(name))?;
    Some(run(move || reader(&bytes)).await)
}

async fn run(work: impl FnOnce() -> Result<String> + Send + 'static) -> Result<String> {
    // Un documento roto puede hacer fallar la biblioteca: aquí no pasa nada.
    match tokio::task::spawn_blocking(work).await {
        Ok(text) => text,
        Err(_) => bail!(DAMAGED),
    }
}

fn read_pdf(bytes: &[u8]) -> Result<String> {
    let text = match pdf_extract::extract_text_from_mem(bytes) {
        Ok(text) => text,
        Err(_) if bytes.windows(8).any(|part| part == b"/Encrypt") => bail!("El PDF está protegido con contraseña."),
        Err(error) => {
            tracing::warn!(%error, "PDF ilegible");
            bail!(DAMAGED)
        }
    };
    if text.trim().is_empty() {
        bail!("El PDF no contiene texto: seguramente son páginas escaneadas.");
    }
    let mut lines: Vec<&str> = text.lines().map(str::trim_end).collect();
    lines.dedup_by(|a, b| a.is_empty() && b.is_empty());
    Ok(lines.join("\n").trim().to_string())
}

/// Se escribe aparte y se cambia al final, para no dejar nunca uno a medias.
pub(crate) async fn replace_file(path: &Path, bytes: &[u8]) -> Result<()> {
    let folder = path.parent().context("la ruta no tiene carpeta")?;
    tokio::fs::create_dir_all(folder).await.with_context(|| format!("no se pudo crear {}", folder.display()))?;
    let part = folder.join(format!(".nova-{}.tmp", crate::protocol::new_id()));
    let written = async {
        tokio::fs::write(&part, bytes).await?;
        if let Ok(data) = tokio::fs::metadata(path).await {
            tokio::fs::set_permissions(&part, data.permissions()).await?;
        }
        tokio::fs::rename(&part, path).await
    }
    .await;
    if let Err(error) = written {
        let _ = tokio::fs::remove_file(&part).await;
        // Word y Excel bloquean en Windows lo que tienen abierto.
        if cfg!(windows) && matches!(error.raw_os_error(), Some(5 | 32 | 33)) {
            bail!("{} está abierto en otro programa o protegido. Pide al usuario que lo cierre.", path.display());
        }
        return Err(error).with_context(|| format!("no se pudo escribir {}", path.display()));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs::File;
    use std::io::Write;

    #[tokio::test]
    async fn word_documents_become_text() {
        let folder = tempfile::tempdir().unwrap();
        let path = folder.path().join("carta.docx");
        let mut archive = zip::ZipWriter::new(File::create(&path).unwrap());
        archive.start_file("word/document.xml", zip::write::SimpleFileOptions::default()).unwrap();
        archive
            .write_all(
                "<w:document><w:body><w:p><w:pPr><w:tabs/></w:pPr><w:r><w:t>Hola &amp; adiós</w:t></w:r></w:p>\
                 <w:p><w:r><w:t xml:space=\"preserve\">Año </w:t><w:tab/><w:t>2026</w:t></w:r></w:p></w:body></w:document>"
                    .as_bytes(),
            )
            .unwrap();
        archive.finish().unwrap();
        assert_eq!(read(&path).await.unwrap().unwrap(), "Hola & adiós\n\nAño \t2026");
    }

    #[tokio::test]
    async fn broken_documents_are_an_error_and_other_files_are_ignored() {
        let folder = tempfile::tempdir().unwrap();
        for name in ["roto.pdf", "roto.docx", "roto.xlsx"] {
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

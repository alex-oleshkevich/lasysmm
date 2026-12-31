use std::io::{Cursor, Read};

use anyhow::{Context, Result, bail};

use crate::search::entities;

/// Брендбуки с картинками весят десятки мегабайт, а текста в них мало.
pub const MAX_BYTES: u64 = 40 << 20;
const MAX_XML: u64 = 16 << 20;

/// Текст PDF или документа Word. `None` — это не они.
pub fn text(name: &str, bytes: &[u8]) -> Option<Result<String>> {
    let text = if bytes.starts_with(b"%PDF") {
        pdf_extract::extract_text_from_mem(bytes).context("PDF не разобрать: он испорчен или под паролем")
    } else if name.to_lowercase().ends_with(".docx") {
        word(bytes).context("документ Word не открылся")
    } else {
        return None;
    };
    Some(text.and_then(|text| {
        if text.trim().is_empty() {
            bail!("в «{name}» нет текста, это картинки или скан: попроси у человека снимки нужных страниц");
        }
        Ok(text)
    }))
}

fn word(bytes: &[u8]) -> Result<String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut xml = String::new();
    archive.by_name("word/document.xml")?.take(MAX_XML).read_to_string(&mut xml)?;
    let mut text = String::new();
    for part in xml.split('<').skip(1) {
        let (tag, after) = part.split_once('>').unwrap_or((part, ""));
        match tag.split([' ', '/']).find(|word| !word.is_empty()) {
            // Текст стоит только в w:t: в прочих — коды полей и удалённое.
            Some("w:t") if !tag.starts_with('/') && !tag.ends_with('/') => text += &entities(after),
            Some("w:p") if tag.starts_with('/') => text.push('\n'),
            Some("w:br") => text.push('\n'),
            Some("w:tab") => text.push('\t'),
            _ => {}
        }
    }
    Ok(text)
}

#[cfg(test)]
mod tests {
    use std::io::Write;

    use zip::write::SimpleFileOptions;

    use super::*;

    fn docx(body: &str) -> Vec<u8> {
        let mut zip = zip::ZipWriter::new(Cursor::new(Vec::new()));
        zip.start_file("word/document.xml", SimpleFileOptions::default()).unwrap();
        zip.write_all(body.as_bytes()).unwrap();
        zip.finish().unwrap().into_inner()
    }

    fn pdf(content: &str) -> Vec<u8> {
        let stream = format!("<< /Length {} >>\nstream\n{content}\nendstream", content.len());
        let objects = [
            "<< /Type /Catalog /Pages 2 0 R >>",
            "<< /Type /Pages /Kids [3 0 R] /Count 1 >>",
            "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 200 200] /Contents 4 0 R /Resources << /Font << /F1 5 0 R >> >> >>",
            &stream,
            "<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica >>",
        ];
        let mut out = String::from("%PDF-1.4\n");
        let mut offsets = Vec::new();
        for (i, object) in objects.iter().enumerate() {
            offsets.push(out.len());
            out += &format!("{} 0 obj\n{object}\nendobj\n", i + 1);
        }
        let start = out.len();
        out += &format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1);
        for offset in offsets {
            out += &format!("{offset:010} 00000 n \n");
        }
        out += &format!("trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{start}\n%%EOF", objects.len() + 1);
        out.into_bytes()
    }

    #[test]
    fn pdf_and_word_become_text_and_broken_ones_say_why() {
        let word = docx(
            r#"<w:document><w:body><w:p><w:r><w:t>Шарф</w:t></w:r><w:r><w:tab/><w:t xml:space="preserve"> 2 &amp; 3</w:t></w:r></w:p><w:p><w:instrText>PAGE</w:instrText><w:r><w:t>Белый</w:t></w:r></w:p></w:body></w:document>"#,
        );
        assert_eq!(text("Прайс.DOCX", &word).unwrap().unwrap(), "Шарф\t 2 & 3\nБелый\n");
        let page = pdf("BT /F1 12 Tf 20 100 Td (Scarf 2900) Tj ET");
        assert!(text("a.pdf", &page).unwrap().unwrap().contains("Scarf 2900"));
        for (name, bytes) in [("скан.pdf", pdf("")), ("a.pdf", b"%PDF-1.4 x".to_vec()), ("a.docx", vec![1])]
        {
            assert!(text(name, &bytes).unwrap().is_err(), "{name}");
        }
        assert!(text("a.txt", b"hello").is_none());
    }
}

use std::io::{Cursor, Read, Write};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

use anyhow::{Context, Result, anyhow, bail};

use crate::search::entities;

/// Брендбуки с картинками весят десятки мегабайт, а текста в них мало.
pub const MAX_BYTES: u64 = 40 << 20;
const MAX_XML: u64 = 16 << 20;
const MAX_TEXT: u64 = 4 << 20;
const PATIENCE: Duration = Duration::from_secs(30);
const APART_FLAG: &str = "--read-document";
/// Ставит приложение: тесты разбирают файлы в своём процессе.
static APART: AtomicBool = AtomicBool::new(false);

pub fn is_binary(name: &str) -> bool {
    let name = name.to_lowercase();
    name.ends_with(".pdf") || name.ends_with(".docx")
}

/// Первая строка `main`. Чужой файл может зациклить разбор или переполнить стек, поэтому его читает
/// отдельный процесс этой же программы. `true` — это он и есть, пора выходить.
pub fn serve() -> bool {
    let mut args = std::env::args().skip(1);
    if args.next().as_deref() != Some(APART_FLAG) {
        APART.store(true, Ordering::Relaxed);
        return false;
    }
    limit_memory();
    let name = args.next().unwrap_or_default();
    let mut bytes = Vec::new();
    let read = std::io::stdin().read_to_end(&mut bytes).map_err(anyhow::Error::from);
    match read.and_then(|_| parse(&name, &bytes)) {
        Ok(text) => {
            let _ = std::io::stdout().write_all(text.as_bytes());
        }
        Err(error) => {
            eprint!("{error:#}");
            std::process::exit(1);
        }
    }
    true
}

#[cfg(unix)]
fn limit_memory() {
    let memory = libc::rlimit { rlim_cur: 2 << 30, rlim_max: 2 << 30 };
    let none = libc::rlimit { rlim_cur: 0, rlim_max: 0 };
    // Срок держит родитель, а без него разбор не должен крутиться вечно.
    let time = libc::rlimit { rlim_cur: PATIENCE.as_secs(), rlim_max: PATIENCE.as_secs() };
    // Отказ не мешает разбору: на Mac предел памяти не поддержан.
    unsafe {
        libc::setrlimit(libc::RLIMIT_AS, &memory);
        libc::setrlimit(libc::RLIMIT_CORE, &none);
        libc::setrlimit(libc::RLIMIT_CPU, &time);
    }
}

#[cfg(not(unix))]
fn limit_memory() {}

/// Текст PDF или документа Word.
pub fn text(name: &str, bytes: Vec<u8>) -> Result<String> {
    if !APART.load(Ordering::Relaxed) {
        return parse(name, &bytes);
    }
    let mut child = Command::new(std::env::current_exe()?)
        .args([APART_FLAG, name])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()?;
    let (mut to, out, err) = (child.stdin.take(), child.stdout.take(), child.stderr.take());
    thread::spawn(move || to.as_mut().map(|to| to.write_all(&bytes)));
    let drain = |from: Option<Box<dyn Read + Send>>| {
        thread::spawn(move || {
            let mut got = Vec::new();
            if let Some(mut from) = from {
                let _ = (&mut from).take(MAX_TEXT).read_to_end(&mut got);
                let _ = std::io::copy(&mut from, &mut std::io::sink());
            }
            String::from_utf8_lossy(&got).into_owned()
        })
    };
    let out = drain(out.map(|out| Box::new(out) as _));
    let err = drain(err.map(|err| Box::new(err) as _));
    let started = Instant::now();
    let status = loop {
        if let Some(status) = child.try_wait()? {
            break status;
        }
        if started.elapsed() > PATIENCE {
            child.kill()?;
            child.wait()?;
            bail!("«{name}» разбирается слишком долго");
        }
        thread::sleep(Duration::from_millis(20));
    };
    let joined = |thread: thread::JoinHandle<String>| thread.join().unwrap_or_default();
    let (text, reason) = (joined(out), joined(err));
    if status.success() {
        return Ok(text);
    }
    // Код 1 — разбор объяснил сам, всё прочее — процесс упал.
    match status.code() {
        Some(1) => Err(anyhow!("{reason}")),
        _ => bail!("«{name}» не прочитать: файл испорчен или слишком тяжёлый"),
    }
}

fn parse(name: &str, bytes: &[u8]) -> Result<String> {
    let text = if name.to_lowercase().ends_with(".pdf") {
        pdf_extract::extract_text_from_mem(bytes).context("PDF не разобрать: он испорчен или под паролем")?
    } else {
        word(bytes).context("документ Word не открылся")?
    };
    if text.trim().is_empty() {
        bail!("в «{name}» нет текста, это картинки или скан: попроси у человека снимки нужных страниц");
    }
    Ok(text)
}

fn word(bytes: &[u8]) -> Result<String> {
    let mut archive = zip::ZipArchive::new(Cursor::new(bytes))?;
    let mut xml = Vec::new();
    archive.by_name("word/document.xml")?.take(MAX_XML).read_to_end(&mut xml)?;
    // Обрезка по пределу может разрубить букву пополам.
    let xml = String::from_utf8_lossy(&xml);
    let mut text = String::new();
    for part in xml.split('<').skip(1) {
        let (tag, after) = part.split_once('>').unwrap_or((part, ""));
        match tag.split(|c: char| c.is_whitespace() || c == '/').find(|word| !word.is_empty()) {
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
            r#"<w:document><w:body><w:p><w:r><w:t>Шарф</w:t></w:r><w:r><w:tab/><w:t
xml:space="preserve"> 2 &amp; 3&apos;</w:t></w:r></w:p><w:p><w:instrText>PAGE</w:instrText><w:r><w:t>Белый</w:t></w:r></w:p></w:body></w:document>"#,
        );
        assert_eq!(text("Прайс.DOCX", word).unwrap(), "Шарф\t 2 & 3'\nБелый\n");
        let page = pdf("BT /F1 12 Tf 20 100 Td (Scarf 2900) Tj ET");
        assert!(text("a.pdf", page).unwrap().contains("Scarf 2900"));
        for (name, bytes) in [("скан.pdf", pdf("")), ("a.pdf", b"%PDF-1.4 x".to_vec()), ("a.docx", vec![1])]
        {
            assert!(text(name, bytes).is_err(), "{name}");
        }
    }
}

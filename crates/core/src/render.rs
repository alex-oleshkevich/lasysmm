use std::fmt::Write as _;
use std::fs;
use std::io::Cursor;
use std::path::{Path, PathBuf};
use std::sync::{Arc, LazyLock};

use anyhow::{Context, Result, bail};
use image::codecs::jpeg::JpegEncoder;
use image::imageops::{self, FilterType};
use image::{DynamicImage, ImageDecoder, ImageReader, Rgb, RgbImage, RgbaImage};
use resvg::tiny_skia::{Pixmap, Transform};
use resvg::usvg::{self, fontdb};

use crate::model::{Align, Format, Layer, Mark, Scene, Slide, Text};

pub const FONTS: [&str; 6] = ["Inter", "Unbounded", "Montserrat", "Playfair Display", "Oswald", "Caveat"];
pub const FONT_FILES: [&[u8]; 9] = [
    include_bytes!("../fonts/Inter-Regular.ttf"),
    include_bytes!("../fonts/Inter-Medium.ttf"),
    include_bytes!("../fonts/Inter-SemiBold.ttf"),
    include_bytes!("../fonts/Inter-Bold.ttf"),
    include_bytes!("../fonts/Unbounded-Bold.ttf"),
    include_bytes!("../fonts/Montserrat-Bold.ttf"),
    include_bytes!("../fonts/PlayfairDisplay-Bold.ttf"),
    include_bytes!("../fonts/Oswald-SemiBold.ttf"),
    include_bytes!("../fonts/Caveat-Bold.ttf"),
];
const LINE_HEIGHT: f32 = 1.16;
pub const MAX_SLIDES: usize = 10;
const SMALL: u32 = 288;

static OPTIONS: LazyLock<usvg::Options<'static>> = LazyLock::new(|| {
    let mut fonts = fontdb::Database::new();
    for file in FONT_FILES {
        fonts.load_font_data(file.to_vec());
    }
    // Свои эмодзи и письменности вшитых шрифтов не покрывают.
    fonts.load_system_fonts();
    fonts.set_sans_serif_family("Inter");
    usvg::Options { fontdb: Arc::new(fonts), font_family: "Inter".into(), ..Default::default() }
});

/// Собирает кадры в `dir`. Папка появляется целиком или не появляется совсем.
pub fn build(scene: &Scene, dir: &Path, file: &dyn Fn(&str) -> Result<PathBuf>) -> Result<()> {
    build_over(scene, dir, file, &[], &[])
}

/// Прежняя сборка: её неизменившиеся кадры берутся готовыми.
pub struct Ready {
    pub dir: PathBuf,
    pub scene: Scene,
    pub layers: Vec<Layer>,
}

impl Ready {
    /// Переставленный кадр не перерисовывается: исходное фото могли заменить или убрать.
    fn take(
        &self,
        slide: &Slide,
        format: Format,
        to: usize,
        wanted: Option<usize>,
        part: &Path,
    ) -> Option<Vec<Layer>> {
        let old = &self.scene.slides;
        // Две копии равны по сцене, но одну могли отретушировать: берётся та, что переехала.
        let from = wanted
            .filter(|from| old.get(*from) == Some(slide))
            .or_else(|| old.iter().position(|old| old == slide))
            .filter(|_| self.scene.format == format)?;
        for size in ["", "s"] {
            let name = |i: usize| format!("{size}{}.jpg", i + 1);
            fs::copy(self.dir.join(name(from)), part.join(name(to))).ok()?;
        }
        let layers = self.layers.iter().filter(|layer| layer.slide as usize == from);
        Some(layers.map(|layer| Layer { slide: to as u32, ..layer.clone() }).collect())
    }
}

/// `order`: откуда переехал каждый кадр. `ready`: прежняя сборка и следом запас на случай пропавшего фото.
pub fn build_over(
    scene: &Scene,
    dir: &Path,
    file: &dyn Fn(&str) -> Result<PathBuf>,
    order: &[Option<usize>],
    ready: &[Ready],
) -> Result<()> {
    if scene.slides.is_empty() {
        bail!("в сборке нет ни кадров slides, ни кусков clips");
    }
    if scene.slides.len() > MAX_SLIDES {
        bail!("в карусели больше {MAX_SLIDES} кадров, Инстаграм столько не примет");
    }
    let part = dir.with_extension("part");
    let _ = fs::remove_dir_all(&part);
    fs::create_dir_all(&part)?;
    let mut layers = Vec::new();
    for (i, slide) in scene.slides.iter().enumerate() {
        let wanted = order.get(i).copied().unwrap_or(Some(i));
        if let Some(found) = ready.first().and_then(|ready| ready.take(slide, scene.format, i, wanted, &part))
        {
            layers.extend(found);
            continue;
        }
        let (picture, found) = match draw(slide, scene.format, i as u32, file) {
            Ok(drawn) => drawn,
            Err(error) => {
                let mut spare = ready.iter().skip(1);
                let Some(found) = spare.find_map(|ready| ready.take(slide, scene.format, i, None, &part))
                else {
                    return Err(error);
                };
                layers.extend(found);
                continue;
            }
        };
        fs::write(part.join(format!("{}.jpg", i + 1)), jpeg(&picture, 92)?)?;
        // Полный кадр, сжатый видеокартой до миниатюры, рябит.
        let (width, height) = picture.dimensions();
        let small = imageops::resize(&picture, SMALL, SMALL * height / width, FilterType::Triangle);
        fs::write(part.join(format!("s{}.jpg", i + 1)), jpeg(&small, 88)?)?;
        layers.extend(found);
    }
    fs::write(part.join("layers.json"), serde_json::to_vec(&layers)?)?;
    let _ = fs::remove_dir_all(dir);
    fs::rename(&part, dir)?;
    Ok(())
}

fn draw(
    slide: &Slide,
    format: Format,
    index: u32,
    file: &dyn Fn(&str) -> Result<PathBuf>,
) -> Result<(RgbImage, Vec<Layer>)> {
    let (width, height) = format.size();
    let mut picture = match &slide.image {
        Some(name) => cover(&open(&file(name)?)?, slide, width, height),
        None => RgbImage::from_pixel(width, height, Rgb(rgb(&slide.background).unwrap_or([241; 3]))),
    };
    let light = 1.0 - slide.shade.clamp(0.0, 0.8);
    if light < 1.0 {
        for value in picture.iter_mut() {
            *value = (f32::from(*value) * light) as u8;
        }
    }
    let mut svg = String::new();
    let mut layers = Vec::new();
    for text in slide.texts.iter().filter(|text| !text.text.trim().is_empty()) {
        layers.push(Layer { slide: index, ..place(text, format, &mut svg) });
    }
    overlay(&mut picture, &svg)?;
    Ok((picture, layers))
}

/// Одни тексты кадра на прозрачном фоне: окно само двигает их, пока тянут мышью.
pub fn lettering(texts: &[Text], format: Format) -> Result<RgbaImage> {
    let (width, height) = format.size();
    let mut svg = String::new();
    for text in texts.iter().filter(|text| !text.text.trim().is_empty()) {
        place(text, format, &mut svg);
    }
    let drawn = pixmap(width, height, &svg)?;
    let bytes = drawn.pixels().iter().flat_map(|pixel| {
        let color = pixel.demultiply();
        [color.red(), color.green(), color.blue(), color.alpha()]
    });
    RgbaImage::from_raw(width, height, bytes.collect()).context("пустой кадр")
}

/// Кадр без одного текста: под ним показывают тот, что тянут.
pub fn without(
    slide: &Slide,
    format: Format,
    id: &str,
    file: &dyn Fn(&str) -> Result<PathBuf>,
) -> Result<RgbImage> {
    let mut slide = slide.clone();
    slide.texts.retain(|text| text.id != id);
    Ok(draw(&slide, format, 0, file)?.0)
}

const MAX_FILE_BYTES: u64 = 256 << 20;
const MAX_DECODED_BYTES: u64 = 512 << 20;

pub fn open(path: &Path) -> Result<DynamicImage> {
    let name = || path.file_name().unwrap_or_default().to_string_lossy().into_owned();
    if path.metadata()?.len() > MAX_FILE_BYTES {
        bail!("«{}» слишком большой", name());
    }
    let mut decoder = ImageReader::open(path)?
        .with_guessed_format()?
        .into_decoder()
        .with_context(|| format!("«{}» не открывается как картинка", name()))?;
    // Маленький файл может обещать картинку на десятки гигабайт.
    if decoder.total_bytes() > MAX_DECODED_BYTES {
        bail!("«{}» слишком большой", name());
    }
    let turn = decoder.orientation()?;
    let mut picture = DynamicImage::from_decoder(decoder)
        .with_context(|| format!("«{}» не открывается как картинка", name()))?;
    picture.apply_orientation(turn);
    Ok(picture)
}

pub fn cover(source: &DynamicImage, slide: &Slide, width: u32, height: u32) -> RgbImage {
    let (sw, sh) = (source.width() as f32, source.height() as f32);
    let scale = (width as f32 / sw).max(height as f32 / sh) * slide.zoom.clamp(1.0, 6.0);
    let (cw, ch) = ((width as f32 / scale).min(sw), (height as f32 / scale).min(sh));
    let x = (slide.focus_x.clamp(0.0, 1.0) * sw - cw / 2.0).clamp(0.0, sw - cw);
    let y = (slide.focus_y.clamp(0.0, 1.0) * sh - ch / 2.0).clamp(0.0, sh - ch);
    let cut = source.crop_imm(x as u32, y as u32, cw.max(1.0) as u32, ch.max(1.0) as u32);
    cut.resize_exact(width, height, FilterType::CatmullRom).into_rgb8()
}

/// Поля, которые не закрывает сам Инстаграм: сверху, снизу и по бокам.
pub fn safe(format: Format) -> (f32, f32, f32) {
    match format {
        Format::Post | Format::Carousel => (0.035, 0.035, 0.05),
        Format::Story => (0.13, 0.18, 0.06),
        Format::Reel => (0.11, 0.26, 0.06),
    }
}

pub fn place(text: &Text, format: Format, svg: &mut String) -> Layer {
    let (width, height) = format.size();
    let (w, h) = (width as f32, height as f32);
    let (top, bottom, side) = safe(format);
    let room_w = (text.width.clamp(0.1, 1.0) * w).min(w * (1.0 - 2.0 * side));
    let room_h = h * (1.0 - top - bottom);
    let font = FONTS.into_iter().find(|font| *font == text.font).unwrap_or("Inter");

    let mut size = text.size.clamp(0.015, 0.4) * w;
    let (lines, block_w) = loop {
        let (lines, widest) = wrap(&text.text, font, size, room_w);
        let fits = widest <= room_w && lines.len() as f32 * size * LINE_HEIGHT <= room_h;
        if fits || size < 14.0 {
            break (lines, widest.min(room_w));
        }
        size *= 0.93;
    };
    let block_h = lines.len() as f32 * size * LINE_HEIGHT;
    let pad = if text.box_color.is_some() { size * 0.35 } else { size * 0.12 };

    let half = block_w / 2.0 + pad;
    let cx = (text.x * w).clamp(w * side + half, (w * (1.0 - side) - half).max(w * side + half));
    let half_h = block_h / 2.0 + pad * 0.6;
    let cy = (text.y * h).clamp(h * top + half_h, (h * (1.0 - bottom) - half_h).max(h * top + half_h));
    let (left, up) = (cx - half, cy - half_h);

    if let Some(color) = text.box_color.as_deref().filter(|color| rgb(color).is_some()) {
        let _ = write!(
            svg,
            r#"<rect x="{left}" y="{up}" width="{}" height="{}" rx="{}" fill="{color}"/>"#,
            half * 2.0,
            half_h * 2.0,
            size * 0.22
        );
    }
    let color = if rgb(&text.color).is_some() { text.color.as_str() } else { "#ffffff" };
    let (anchor, x) = match text.align {
        Align::Left => ("start", left + pad),
        Align::Center => ("middle", cx),
        Align::Right => ("end", left + half * 2.0 - pad),
    };
    for (i, line) in lines.iter().enumerate() {
        let y = cy - block_h / 2.0 + size * LINE_HEIGHT * (i as f32 + 0.5) + size * 0.35;
        let _ = write!(
            svg,
            r#"<text x="{x}" y="{y}" text-anchor="{anchor}" fill="{color}" font-size="{size}" {}>{}</text>"#,
            family(font),
            escape(line)
        );
    }
    Layer {
        id: text.id.clone(),
        x: left / w,
        y: up / h,
        w: half * 2.0 / w,
        h: half_h * 2.0 / h,
        ..Layer::default()
    }
}

fn family(font: &str) -> String {
    let weight = if font == "Oswald" { 600 } else { 700 };
    format!(r#"font-family="{font}" font-weight="{weight}""#)
}

fn wrap(text: &str, font: &str, size: f32, room: f32) -> (Vec<String>, f32) {
    let mut lines = Vec::new();
    let mut widest = 0f32;
    for paragraph in text.trim().lines() {
        let mut line = String::new();
        let mut line_w = 0.0;
        for word in paragraph.split_whitespace() {
            let longer = if line.is_empty() { word.into() } else { format!("{line} {word}") };
            let longer_w = measure(&longer, font, size);
            if longer_w > room && !line.is_empty() {
                widest = widest.max(line_w);
                lines.push(std::mem::replace(&mut line, word.into()));
                line_w = measure(word, font, size);
            } else {
                line = longer;
                line_w = longer_w;
            }
        }
        widest = widest.max(line_w);
        lines.push(line);
    }
    (lines, widest)
}

fn measure(line: &str, font: &str, size: f32) -> f32 {
    let svg =
        document(1, 1, &format!(r#"<text font-size="{size}" {}>{}</text>"#, family(font), escape(line)));
    usvg::Tree::from_str(&svg, &OPTIONS).map_or(0.0, |tree| tree.root().abs_bounding_box().width())
}

fn document(width: u32, height: u32, body: &str) -> String {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="{width}" height="{height}">{body}</svg>"#)
}

fn escape(text: &str) -> String {
    text.chars()
        .filter(|c| !c.is_control())
        .map(|c| match c {
            '&' => "&amp;".into(),
            '<' => "&lt;".into(),
            '>' => "&gt;".into(),
            c => c.to_string(),
        })
        .collect()
}

pub fn rgb(color: &str) -> Option<[u8; 3]> {
    let digits = color.strip_prefix('#').filter(|digits| digits.len() == 6 && digits.is_ascii())?;
    let value = u32::from_str_radix(digits, 16).ok()?;
    Some([(value >> 16) as u8, (value >> 8) as u8, value as u8])
}

fn overlay(picture: &mut RgbImage, body: &str) -> Result<()> {
    if body.is_empty() {
        return Ok(());
    }
    let (width, height) = picture.dimensions();
    let drawn = pixmap(width, height, body)?;
    for (pixel, over) in picture.pixels_mut().zip(drawn.pixels()) {
        let rest = 255 - u32::from(over.alpha());
        for (value, over) in pixel.0.iter_mut().zip([over.red(), over.green(), over.blue()]) {
            *value = (u32::from(over) + u32::from(*value) * rest / 255).min(255) as u8;
        }
    }
    Ok(())
}

pub fn pixmap(width: u32, height: u32, body: &str) -> Result<Pixmap> {
    let tree = usvg::Tree::from_str(&document(width, height, body), &OPTIONS)?;
    let mut drawn = Pixmap::new(width, height).context("пустой кадр")?;
    resvg::render(&tree, Transform::identity(), &mut drawn.as_mut());
    Ok(drawn)
}

pub fn jpeg(picture: &RgbImage, quality: u8) -> Result<Vec<u8>> {
    let mut bytes = Cursor::new(Vec::new());
    JpegEncoder::new_with_quality(&mut bytes, quality).encode_image(picture)?;
    Ok(bytes.into_inner())
}

/// Картинка для модели: не больше `side` по длинной стороне.
pub fn small_jpeg(path: &Path, side: u32) -> Result<Vec<u8>> {
    jpeg(&open(path)?.thumbnail(side, side).into_rgb8(), 85)
}

/// Кадр с номерами меток: по нему модель понимает, на что показал человек.
pub fn numbered(picture: &DynamicImage, marks: &[(usize, &Mark)]) -> Result<Vec<u8>> {
    let mut picture = picture.thumbnail(1024, 1024).into_rgb8();
    let (w, h) = (picture.width() as f32, picture.height() as f32);
    let mut svg = String::new();
    for (n, mark) in marks {
        let (Some(x), Some(y)) = (mark.x, mark.y) else { continue };
        let (x, y) = (x * w, y * h);
        let _ = write!(
            svg,
            r##"<circle cx="{x}" cy="{y}" r="20" fill="#ffe14a" stroke="#1c1e20" stroke-width="3"/><text x="{x}" y="{}" text-anchor="middle" font-size="24" {}>{n}</text>"##,
            y + 8.5,
            family("Inter")
        );
    }
    overlay(&mut picture, &svg)?;
    jpeg(&picture, 85)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_long_title_with_markup_stays_inside_the_frame() {
        let text = Text {
            id: "title".into(),
            text: "Тёплый шарф <из> мериноса & «ничего» не колется даже самой зимой".into(),
            font: "Unbounded".into(),
            x: 0.99,
            y: 0.0,
            size: 0.12,
            ..Text::default()
        };
        let mut svg = String::new();
        let layer = place(&text, Format::Post, &mut svg);
        assert!(svg.matches("<text").count() > 1);
        assert!(layer.x >= 0.0 && layer.y >= 0.0);
        assert!(layer.x + layer.w <= 1.0 && layer.y + layer.h <= 1.0);
        assert!(pixmap(1080, 1350, &svg).unwrap().pixels().iter().any(|p| p.alpha() > 0));
    }
}

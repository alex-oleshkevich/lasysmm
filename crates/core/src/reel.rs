use std::fs;
use std::path::{Path, PathBuf};
use std::process::Stdio;

use anyhow::{Context, Result, bail};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::Command;
use tokio::task::spawn_blocking;

use crate::media::{self, Info, seconds, tool};
use crate::model::{Clip, Format, Layer, Scene, Slide, Subtitle, Text};
use crate::render;

const FPS: u64 = 30;
const MIN_CLIP_MS: u64 = 300;
const HEIGHT: u32 = 1920;
const WIDTH: u32 = 1080;
/// Кадров в секунду для ленты под роликом.
pub const THUMBS_PER_SECOND: u64 = 4;
pub const WAVE_POINTS: usize = 270;

pub fn max_ms(format: Format) -> u64 {
    if format == Format::Story { 60_000 } else { 90_000 }
}

struct Source {
    path: PathBuf,
    /// Пусто у неподвижного снимка.
    info: Option<Info>,
}

/// Кому говорить, какой ролик вышел после сверки с файлами и сколько процентов готово.
pub type Told<'a> = dyn Fn(&Scene, u8) + Send + Sync + 'a;

/// Собирает ролик в `dir` и возвращает сборку, какой она вышла: с подрезанными кусками и склейками в такт.
pub async fn build(
    scene: Scene,
    dir: PathBuf,
    file: impl Fn(&str) -> Result<PathBuf> + Send + 'static,
    // Без него это правка руками: кусок ставят ровно, и такт его не подвигает.
    told: Option<&Told<'_>>,
) -> Result<Scene> {
    let part = Part(dir.with_extension("part"));
    let _ = fs::remove_dir_all(&part.0);
    fs::create_dir_all(&part.0)?;

    let (place, is_by_hand) = (part.0.clone(), told.is_none());
    let (scene, sources, music) = spawn_blocking(move || {
        let sources = scene.clips.iter().map(|clip| open(&file(&clip.file)?)).collect::<Result<Vec<_>>>()?;
        let music = scene.music.as_ref().map(|music| file(&music.file)).transpose()?;
        anyhow::Ok((arrange(scene, &sources, is_by_hand)?, sources, music))
    })
    .await??;
    // Порядок кусков человек видит до того, как нарисованы субтитры.
    if let Some(told) = told {
        told(&scene, 0);
    }
    let (scene, command) = spawn_blocking(move || {
        let command = prepare(&scene, &sources, music.as_deref(), &place)?;
        anyhow::Ok((scene, command))
    })
    .await??;
    let total = scene.duration_ms().max(1);
    let done = |ms: u64| {
        if let Some(told) = told {
            told(&scene, (ms * 100 / total).min(99) as u8);
        }
    };
    ffmpeg(command, done).await?;

    let (video, place) = (part.0.join("video.mp4"), part.0.clone());
    ffmpeg(thumbs(&video, &place), |_| {}).await?;
    let has_music = scene.music.is_some();
    spawn_blocking(move || {
        render::jpeg(&media::still(&video, 0, WIDTH)?.into_rgb8(), 90)
            .and_then(|cover| Ok(fs::write(place.join("cover.jpg"), cover)?))?;
        if has_music {
            let wave = media::wave(&place.join("music.wav"), WAVE_POINTS);
            fs::write(place.join("wave.json"), serde_json::to_vec(&wave)?)?;
            fs::remove_file(place.join("music.wav"))?;
        }
        anyhow::Ok(())
    })
    .await??;
    for entry in fs::read_dir(&part.0)?.flatten() {
        let name = entry.file_name();
        if name.to_string_lossy().starts_with("tmp-") {
            fs::remove_file(entry.path())?;
        }
    }
    let _ = fs::remove_dir_all(&dir);
    fs::rename(&part.0, &dir)?;
    Ok(scene)
}

/// Недоделанная папка исчезает при любом исходе, даже если работу остановили.
struct Part(PathBuf);

impl Drop for Part {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn open(path: &Path) -> Result<Source> {
    if render::open(path).is_ok() {
        return Ok(Source { path: path.into(), info: None });
    }
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let info = media::probe(path).with_context(|| format!("«{name}» не открывается"))?;
    if info.width == 0 {
        bail!("«{name}» — это звук, а в clips нужны видео и снимки");
    }
    Ok(Source { path: path.into(), info: Some(info) })
}

fn arrange(mut scene: Scene, sources: &[Source], is_by_hand: bool) -> Result<Scene> {
    for (clip, source) in scene.clips.iter_mut().zip(sources) {
        if let Some(info) = source.info {
            clip.to_ms = clip.to_ms.min(info.duration_ms);
        }
        if clip.length_ms() < MIN_CLIP_MS {
            bail!(
                "у куска «{}» пустой отрезок {}–{} мс, а файл длится {} мс",
                clip.file,
                clip.from_ms,
                clip.to_ms,
                source.info.map_or(0, |info| info.duration_ms)
            );
        }
    }
    let beat = scene.music.as_ref().and_then(|music| music.bpm).filter(|bpm| (40.0..=240.0).contains(bpm));
    if let Some(bpm) = beat.filter(|_| !is_by_hand) {
        let limits: Vec<u64> =
            sources.iter().map(|s| s.info.map_or(u64::MAX, |info| info.duration_ms)).collect();
        to_beat(&mut scene, 60_000.0 / f64::from(bpm), &limits);
    }
    let total = scene.duration_ms();
    let (min, max) = (3_000, max_ms(scene.format));
    if total < min || total > max {
        bail!("ролик длится {} с, а нужно от {} до {}", total / 1000, min / 1000, max / 1000);
    }
    scene.subtitles.retain_mut(|line| {
        line.to_ms = line.to_ms.min(total);
        !line.text.trim().is_empty() && line.to_ms > line.from_ms
    });
    scene.subtitles.sort_by_key(|line| line.from_ms);
    for i in 1..scene.subtitles.len() {
        let next = scene.subtitles[i].from_ms;
        let line = &mut scene.subtitles[i - 1];
        line.to_ms = line.to_ms.min(next);
    }
    scene.subtitles.retain(|line| line.to_ms > line.from_ms);
    scene.slides.clear();
    Ok(scene)
}

/// Двигает каждую склейку на ближайшую долю. Субтитры остаются при своих кусках.
fn to_beat(scene: &mut Scene, beat: f64, limits: &[u64]) {
    let at = |n: u64| (n as f64 * beat).round() as u64;
    let old: Vec<(u64, u64)> = scene
        .clips
        .iter()
        .scan(0, |start, clip| {
            let from = *start;
            *start += clip.length_ms();
            Some((from, *start))
        })
        .collect();
    let mut last = 0;
    let mut new = Vec::new();
    for ((clip, &(_, end)), &limit) in scene.clips.iter_mut().zip(&old).zip(limits) {
        let room = limit.saturating_sub(clip.from_ms);
        let mut next = ((end as f64 / beat).round() as u64).max(last + 1);
        while next > last + 1 && at(next) - at(last) > room {
            next -= 1;
        }
        // Кусок короче одной доли до такта не дотянуть, он остаётся последней неточностью.
        let length = (at(next) - at(last)).min(room);
        clip.to_ms = clip.from_ms + length;
        new.push((at(last), at(last) + length));
        last = next;
    }
    let moved = |ms: u64| {
        let i = old.iter().position(|&(_, end)| ms < end).unwrap_or(old.len() - 1);
        (new[i].0 + ms.saturating_sub(old[i].0)).min(new[i].1)
    };
    for Subtitle { from_ms, to_ms, .. } in &mut scene.subtitles {
        *from_ms = moved(*from_ms);
        *to_ms = moved(to_ms.saturating_sub(1)) + 1;
    }
}

fn prepare(scene: &Scene, sources: &[Source], music: Option<&Path>, dir: &Path) -> Result<Command> {
    let mut command = Command::new(tool("ffmpeg"));
    command.args(["-v", "error", "-nostdin", "-y", "-progress", "pipe:1"]);
    let mut graph = String::new();
    let mut joined = String::new();
    let mut end_ms = 0;
    let frame = |ms: u64| (ms * FPS + 500) / 1000;
    for (i, (clip, source)) in scene.clips.iter().zip(sources).enumerate() {
        let start_ms = end_ms;
        end_ms += clip.length_ms();
        // Длина в целых кадрах от начала ролика: ошибка округления не копится от склейки к склейке.
        let frames = frame(end_ms) - frame(start_ms);
        let length = seconds(frames * 1000 / FPS);
        let picture = match &source.info {
            Some(info) => {
                command.args(["-ss", &seconds(clip.from_ms), "-t", &seconds(clip.length_ms() + 200)]);
                command.arg("-i").arg(&source.path);
                format!("{}fps={FPS},{}", if info.is_hdr { SDR } else { "" }, crop(clip, info))
            }
            None => {
                let still = dir.join(format!("tmp-{i}.png"));
                let slide = Slide {
                    focus_x: clip.focus_x,
                    focus_y: clip.focus_y,
                    zoom: clip.zoom,
                    ..Slide::default()
                };
                render::cover(&render::open(&source.path)?, &slide, WIDTH, HEIGHT).save(&still)?;
                command.args(["-loop", "1", "-framerate", &FPS.to_string(), "-t", &length, "-i"]);
                command.arg(still);
                "null".into()
            }
        };
        graph += &format!(
            "[{i}:v]{picture},setsar=1,format=yuv420p,tpad=stop_mode=clone:stop_duration=2,\
             trim=end_frame={frames},setpts=PTS-STARTPTS[v{i}];"
        );
        graph += &if source.info.is_some_and(|info| info.has_audio) {
            format!(
                "[{i}:a]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,volume={},\
                 apad,atrim=end={length},asetpts=PTS-STARTPTS[a{i}];",
                clip.volume.clamp(0.0, 2.0)
            )
        } else {
            format!("anullsrc=r=48000:cl=stereo,atrim=end={length},aformat=sample_fmts=fltp[a{i}];")
        };
        joined += &format!("[v{i}][a{i}]");
    }
    let count = scene.clips.len();
    let total = seconds(frame(end_ms) * 1000 / FPS);
    graph += &format!("{joined}concat=n={count}:v=1:a=1[joined][voice];");

    let mut inputs = count;
    let mut shown = "joined".to_owned();
    let mut layers = Vec::new();
    for (n, line) in scene.subtitles.iter().enumerate() {
        for (k, (from, to, picture)) in subtitle(scene, line, &mut layers)?.into_iter().enumerate() {
            let path = dir.join(format!("tmp-s{n}-{k}.png"));
            picture.save_png(&path)?;
            command.arg("-i").arg(path);
            let next = format!("s{n}x{k}");
            graph += &format!(
                "[{shown}][{inputs}:v]overlay=enable='between(t,{},{})'[{next}];",
                seconds(from),
                seconds(to.saturating_sub(5))
            );
            shown = next;
            inputs += 1;
        }
    }
    fs::write(dir.join("layers.json"), serde_json::to_vec(&layers)?)?;

    let mut sound = "voice";
    if let (Some(music), Some(path)) = (&scene.music, music) {
        command.args(["-stream_loop", "-1", "-ss", &seconds(music.from_ms), "-i"]).arg(path);
        let fade = frame(end_ms) as f64 / FPS as f64 - 1.2;
        // Речь прижимает музыку сама, вручную громкость сводить не нужно.
        graph += &format!(
            "[{inputs}:a]aresample=48000,aformat=sample_fmts=fltp:channel_layouts=stereo,volume={},\
             atrim=end={total},afade=t=out:st={fade:.3}:d=1.2,asplit[tune][copy];\
             [voice]asplit[speech][key];\
             [tune][key]sidechaincompress=threshold=0.03:ratio=8:attack=40:release=500[quiet];\
             [speech][quiet]amix=inputs=2:normalize=0:duration=first,alimiter=limit=0.95[mixed];",
            music.volume.clamp(0.0, 1.5)
        );
        sound = "mixed";
    }
    graph.pop();
    command.args(["-filter_complex", &graph]);
    command.args(["-map", &format!("[{shown}]"), "-map", &format!("[{sound}]"), "-t", &total]);
    command
        .args(["-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-maxrate", "12M", "-bufsize", "24M"]);
    command.args(["-pix_fmt", "yuv420p", "-r", &FPS.to_string(), "-g", "30"]);
    command.args(["-colorspace", "bt709", "-color_primaries", "bt709", "-color_trc", "bt709"]);
    command.args(["-c:a", "aac", "-b:a", "192k", "-ar", "48000", "-movflags", "+faststart"]);
    command.arg(dir.join("video.mp4"));
    if music.is_some() {
        command.args(["-map", "[copy]", "-ac", "1", "-ar", "8000"]).arg(dir.join("music.wav"));
    }
    Ok(command)
}

// Айфоны снимают в HDR, без перевода цвета в Инстаграме выцветают.
const SDR: &str = "zscale=t=linear:npl=100,format=gbrpf32le,zscale=p=bt709,tonemap=hable:desat=0,\
                   zscale=t=bt709:m=bt709:r=tv,format=yuv420p,";

fn crop(clip: &Clip, info: &Info) -> String {
    let (w, h) = (info.width as f32, info.height as f32);
    let scale = (WIDTH as f32 / w).max(HEIGHT as f32 / h) * clip.zoom.clamp(1.0, 6.0);
    let side = |size: f32, min: u32| ((size * scale / 2.0).ceil() as u32 * 2).max(min);
    let (sw, sh) = (side(w, WIDTH), side(h, HEIGHT));
    let from = |focus: f32, size: u32, room: u32| {
        (focus.clamp(0.0, 1.0) * size as f32 - room as f32 / 2.0).clamp(0.0, (size - room) as f32) as u32
    };
    format!(
        "scale={sw}:{sh}:flags=bicubic,crop={WIDTH}:{HEIGHT}:{}:{}",
        from(clip.focus_x, sw, WIDTH),
        from(clip.focus_y, sh, HEIGHT)
    )
}

type Shown = (u64, u64, resvg::tiny_skia::Pixmap);

fn subtitle(scene: &Scene, line: &Subtitle, layers: &mut Vec<Layer>) -> Result<Vec<Shown>> {
    let style = &scene.subtitle_style;
    let text = Text {
        id: "subtitles".into(),
        text: line.text.clone(),
        x: 0.5,
        y: style.y,
        // Правее стоят кнопки Reels.
        width: 0.72,
        size: style.size,
        font: style.font.clone(),
        color: style.color.clone(),
        box_color: style.box_color.clone(),
        ..Text::default()
    };
    let mut svg = String::new();
    let layer = render::place(&text, scene.format, &mut svg);
    let (cx, cy) = ((layer.x + layer.w / 2.0) * WIDTH as f32, (layer.y + layer.h / 2.0) * HEIGHT as f32);
    layers.push(Layer { from_ms: Some(line.from_ms), to_ms: Some(line.to_ms), ..layer });
    // Без плашки белые буквы на белом шарфе не прочесть.
    if style.box_color.is_none() {
        svg = format!(
            r##"<g stroke="#000000" stroke-opacity="0.35" stroke-width="{}" stroke-linejoin="round" paint-order="stroke">{svg}</g>"##,
            style.size.clamp(0.015, 0.4) * WIDTH as f32 * 0.09
        );
    }
    let jumps: &[(u64, f32)] = if style.pop { &[(0, 0.75), (60, 1.12), (140, 1.0)] } else { &[(0, 1.0)] };
    let mut shown = Vec::new();
    for (i, (delay, scale)) in jumps.iter().enumerate() {
        let from = line.from_ms + delay;
        let to = jumps.get(i + 1).map_or(line.to_ms, |next| line.from_ms + next.0).min(line.to_ms);
        if from < to {
            let body = format!(
                r#"<g transform="translate({cx} {cy}) scale({scale}) translate({} {})">{svg}</g>"#,
                -cx, -cy
            );
            shown.push((from, to, render::pixmap(WIDTH, HEIGHT, &body)?));
        }
    }
    Ok(shown)
}

fn thumbs(video: &Path, dir: &Path) -> Command {
    let mut command = Command::new(tool("ffmpeg"));
    command.args(["-v", "error", "-nostdin", "-y", "-i"]).arg(video);
    command.args(["-vf", &format!("fps={THUMBS_PER_SECOND}:round=up,scale=-2:104"), "-q:v", "4"]);
    command.arg(dir.join("t%03d.jpg"));
    command
}

/// «Остановить» роняет задачу вместе с процессом ffmpeg. `done` слышит, до какого места ролик готов.
async fn ffmpeg(mut command: Command, done: impl Fn(u64)) -> Result<()> {
    let mut child = command
        .kill_on_drop(true)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .context("Не нашёл ffmpeg: без него ролик не собрать")?;
    let said = child.stdout.take().context("ffmpeg запустился без вывода")?;
    let listen = async {
        let mut lines = BufReader::new(said).lines();
        while let Ok(Some(line)) = lines.next_line().await {
            if let Some(us) = line.strip_prefix("out_time_us=").and_then(|us| us.parse::<u64>().ok()) {
                done(us / 1000);
            }
        }
    };
    let (output, ()) = tokio::join!(child.wait_with_output(), listen);
    let output = output?;
    if !output.status.success() {
        let said = String::from_utf8_lossy(&output.stderr);
        tracing::warn!(%said, "ffmpeg");
        bail!("ffmpeg не собрал ролик: {}", said.lines().next().unwrap_or("без объяснений"));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cuts_land_on_the_beat_and_never_outrun_the_source() {
        let clip = |to_ms| Clip { from_ms: 100, to_ms, ..Clip::default() };
        let mut scene = Scene {
            clips: vec![clip(3_900), clip(2_300), clip(5_000)],
            subtitles: vec![Subtitle { from_ms: 3_800, to_ms: 6_000, text: "а".into() }],
            ..Scene::default()
        };
        to_beat(&mut scene, 500.0, &[3_950, 9_000, 9_000]);
        let mut at = 0;
        for clip in &scene.clips {
            at += clip.length_ms();
            assert_eq!(at % 500, 0, "{at}");
        }
        assert!(scene.clips[0].to_ms <= 3_950);
        assert_eq!(scene.subtitles[0].from_ms, scene.clips[0].length_ms());
    }
}

use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::mpsc::{Receiver, Sender, TryRecvError, channel, sync_channel};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Instant;

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use image::imageops::FilterType;
use image::{DynamicImage, RgbImage};
use serde_json::Value;

const SAMPLE_RATE: u32 = 48_000;
const FPS: u64 = 30;
const FRAMES_AHEAD: usize = 6;
const NOT_STARTED: i64 = i64::MIN;

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Info {
    /// Ноль, если в файле только звук.
    pub width: u32,
    pub height: u32,
    pub duration_ms: u64,
    pub has_audio: bool,
    pub is_hdr: bool,
}

/// Рядом с приложением лежит свой ffmpeg, если его положили при упаковке.
pub fn tool(name: &str) -> PathBuf {
    std::env::current_exe()
        .ok()
        .map(|exe| exe.with_file_name(name))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| name.into())
}

pub fn probe(path: &Path) -> Result<Info> {
    let output = Command::new(tool("ffprobe"))
        .args(["-v", "error", "-show_streams", "-show_format", "-of", "json"])
        .arg(path)
        .output()
        .context("Не нашёл ffmpeg: без него ролики не открыть")?;
    let answer: Value = serde_json::from_slice(&output.stdout).unwrap_or_default();
    let streams = answer["streams"].as_array().cloned().unwrap_or_default();
    let has_audio = streams.iter().any(|stream| stream["codec_type"] == "audio");
    // Обложка внутри mp3 тоже числится видео.
    let video = streams
        .iter()
        .find(|stream| stream["codec_type"] == "video" && stream["disposition"]["attached_pic"] != 1);
    let video = match video {
        Some(video) => video,
        None if has_audio => &Value::Null,
        None => bail!("это не видео и не звук"),
    };
    let side = |name: &str| video[name].as_u64().unwrap_or(0) as u32;
    let (mut width, mut height) = (side("width"), side("height"));
    let turned = video["side_data_list"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|data| data["rotation"].as_i64())
        .any(|angle| angle.rem_euclid(180) == 90);
    if turned {
        std::mem::swap(&mut width, &mut height);
    }
    let seconds: f64 =
        answer["format"]["duration"].as_str().and_then(|text| text.parse().ok()).unwrap_or(0.0);
    Ok(Info {
        width,
        height,
        duration_ms: (seconds * 1000.0) as u64,
        has_audio,
        is_hdr: matches!(video["color_transfer"].as_str(), Some("arib-std-b67" | "smpte2084")),
    })
}

pub struct Frame {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

struct Clock {
    base: Instant,
    /// Микросекунды от `base` до первого слышного звука.
    started: AtomicI64,
}

impl Clock {
    fn new() -> Arc<Self> {
        Arc::new(Self { base: Instant::now(), started: AtomicI64::new(NOT_STARTED) })
    }

    fn now(&self) -> i64 {
        self.base.elapsed().as_micros() as i64
    }

    fn played_ms(&self) -> u64 {
        match self.started.load(Ordering::Relaxed) {
            NOT_STARTED => 0,
            started => ((self.now() - started).max(0) / 1000) as u64,
        }
    }

    // Звуковая карта просит звук рывками, поэтому часы подстраиваются плавно.
    fn correct(&self, heard_us: i64) {
        let measured = self.now() - heard_us;
        let next = match self.started.load(Ordering::Relaxed) {
            NOT_STARTED => measured,
            started => started + (measured - started) / 16,
        };
        self.started.store(next, Ordering::Relaxed);
    }
}

struct Run {
    from_ms: u64,
    clock: Arc<Clock>,
    frames: Receiver<(u64, Frame)>,
    waiting: Option<(u64, Frame)>,
    child: Child,
    sound: Option<Sender<()>>,
}

impl Drop for Run {
    fn drop(&mut self) {
        // Сначала звук: смерть ffmpeg будит его поток, и он успел бы открыть колонки.
        drop(self.sound.take());
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[derive(Default)]
struct Stills {
    wanted: Option<u64>,
    is_busy: bool,
    ready: Option<Frame>,
}

/// Готовый ролик: кадры и звук отдаёт ffmpeg, часы ведёт звук.
pub struct Player {
    path: PathBuf,
    pub info: Info,
    size: (u32, u32),
    sound: Arc<OnceLock<Vec<f32>>>,
    run: Option<Run>,
    stills: Arc<Mutex<Stills>>,
    position_ms: u64,
}

impl Player {
    pub fn open(path: &Path, max_height: u32) -> Result<Self> {
        let info = probe(path)?;
        if info.height == 0 {
            bail!("В файле нет видео");
        }
        let height = info.height.min(max_height) & !1;
        let width = (info.width * height / info.height).max(2) & !1;
        let sound = Arc::new(OnceLock::new());
        if info.has_audio {
            let (path, sound) = (path.to_owned(), sound.clone());
            std::thread::spawn(move || sound.set(read_sound(&path).unwrap_or_default()));
        } else {
            let _ = sound.set(Vec::new());
        }
        let player = Self {
            path: path.to_owned(),
            info,
            size: (width, height),
            sound,
            run: None,
            stills: Arc::default(),
            position_ms: 0,
        };
        player.request_still(0);
        Ok(player)
    }

    pub fn is_playing(&self) -> bool {
        self.run.is_some()
    }

    pub fn position_ms(&self) -> u64 {
        self.position_ms
    }

    pub fn play(&mut self) -> Result<()> {
        if self.position_ms + 50 >= self.info.duration_ms {
            self.position_ms = 0;
        }
        let from_ms = self.position_ms;
        let (width, height) = self.size;
        let mut child = Command::new(tool("ffmpeg"))
            .args(["-v", "error", "-nostdin", "-ss", &seconds(from_ms), "-i"])
            .arg(&self.path)
            .args(["-an", "-vf", &format!("fps={FPS},scale={width}:{height}")])
            .args(["-f", "rawvideo", "-pix_fmt", "bgra", "-"])
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .context("Не нашёл ffmpeg: без него ролик не сыграть")?;
        let mut stdout = child.stdout.take().context("нет вывода ffmpeg")?;
        let (send, frames) = sync_channel(FRAMES_AHEAD);
        let (filling, filled) = channel::<()>();
        std::thread::spawn(move || {
            let mut filling = Some(filling);
            for i in 0.. {
                let mut bgra = vec![0; (width * height * 4) as usize];
                let ms = from_ms + i * 1000 / FPS;
                if stdout.read_exact(&mut bgra).is_err()
                    || send.send((ms, Frame { width, height, bgra })).is_err()
                {
                    return;
                }
                if i + 1 == FRAMES_AHEAD as u64 {
                    drop(filling.take());
                }
            }
        });
        let clock = Clock::new();
        self.run = Some(Run {
            from_ms,
            frames,
            waiting: None,
            child,
            sound: Some(start_sound(self.sound.clone(), from_ms, clock.clone(), filled)),
            clock,
        });
        Ok(())
    }

    pub fn pause(&mut self) {
        self.run = None;
    }

    pub fn seek(&mut self, ms: u64) {
        self.run = None;
        // Вверх: на 33 мс от конца последний кадр уже начался, и ffmpeg не отдаёт ничего.
        self.position_ms = ms.min(self.info.duration_ms.saturating_sub(1000u64.div_ceil(FPS)));
        self.request_still(self.position_ms);
    }

    /// Вызывается на каждый кадр окна. Второе значение — ждать ли ещё.
    pub fn tick(&mut self) -> (Option<Frame>, bool) {
        let Some(run) = &mut self.run else {
            let mut stills = lock(&self.stills);
            let ready = stills.ready.take();
            return (ready, stills.is_busy);
        };
        let now = run.from_ms + run.clock.played_ms();
        let mut shown = None;
        let mut has_ended = false;
        loop {
            if run.waiting.is_none() {
                match run.frames.try_recv() {
                    Ok(next) => run.waiting = Some(next),
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => {
                        has_ended = true;
                        break;
                    }
                }
            }
            if run.waiting.as_ref().is_some_and(|(ms, _)| *ms > now) {
                break;
            }
            shown = run.waiting.take();
        }
        if let Some((ms, _)) = &shown {
            self.position_ms = *ms;
        }
        if has_ended {
            self.position_ms = self.info.duration_ms;
            self.run = None;
        }
        (shown.map(|(_, frame)| frame), self.run.is_some())
    }

    /// Пока готовится один кадр, запоминается только последнее место: перетаскивание не копит ffmpeg.
    fn request_still(&self, ms: u64) {
        let mut stills = lock(&self.stills);
        stills.wanted = Some(ms);
        if std::mem::replace(&mut stills.is_busy, true) {
            return;
        }
        drop(stills);
        let (stills, path, size) = (self.stills.clone(), self.path.clone(), self.size);
        std::thread::spawn(move || {
            loop {
                let wanted = {
                    let mut stills = lock(&stills);
                    match stills.wanted.take() {
                        Some(ms) => ms,
                        None => {
                            stills.is_busy = false;
                            return;
                        }
                    }
                };
                let still = read_still(&path, wanted, size);
                let mut stills = lock(&stills);
                if stills.wanted.is_none() {
                    stills.ready = still;
                }
            }
        });
    }
}

pub(crate) fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

pub fn seconds(ms: u64) -> String {
    format!("{}.{:03}", ms / 1000, ms % 1000)
}

fn read_still(path: &Path, ms: u64, (width, height): (u32, u32)) -> Option<Frame> {
    let output = Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-nostdin", "-ss", &seconds(ms), "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", &format!("scale={width}:{height}")])
        .args(["-f", "rawvideo", "-pix_fmt", "bgra", "-"])
        .output()
        .ok()?;
    (output.stdout.len() == (width * height * 4) as usize).then_some(Frame {
        width,
        height,
        bgra: output.stdout,
    })
}

fn read_sound(path: &Path) -> Option<Vec<f32>> {
    let output = Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(path)
        .args(["-vn", "-f", "f32le", "-ac", "2", "-ar", &SAMPLE_RATE.to_string(), "-"])
        .output()
        .ok()?;
    Some(output.stdout.as_chunks().0.iter().map(|bytes| f32::from_le_bytes(*bytes)).collect())
}

/// Один кадр ролика картинкой, не шире `width`.
pub fn still(path: &Path, ms: u64, width: u32) -> Result<DynamicImage> {
    let output = Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-nostdin", "-ss", &seconds(ms), "-i"])
        .arg(path)
        .args(["-frames:v", "1", "-vf", &format!("scale='min(iw,{width})':-2")])
        .args(["-f", "image2pipe", "-c:v", "png", "-"])
        .output()?;
    image::load_from_memory(&output.stdout).context("в этом месте ролика нет кадра")
}

/// Шесть кадров на одном листе: так модель видит весь ролик за один снимок.
pub fn sheet(path: &Path, info: &Info) -> Result<(DynamicImage, Vec<u64>)> {
    let times: Vec<u64> = (0..6).map(|i| info.duration_ms * (2 * i + 1) / 12).collect();
    let (width, height) = (360, (360 * info.height / info.width.max(1)).max(1));
    let mut sheet = RgbImage::new(width * 3, height * 2);
    let frames: Vec<Result<DynamicImage>> = std::thread::scope(|scope| {
        let runs: Vec<_> = times.iter().map(|ms| scope.spawn(|| still(path, *ms, width))).collect();
        runs.into_iter().map(|run| run.join().unwrap_or_else(|_| bail!("кадр не прочитался"))).collect()
    });
    for (i, frame) in frames.into_iter().enumerate() {
        let frame = frame?.resize_exact(width, height, FilterType::Triangle).into_rgb8();
        let (column, row) = (i as u32 % 3, i as u32 / 3);
        image::imageops::replace(&mut sheet, &frame, (column * width).into(), (row * height).into());
    }
    Ok((sheet.into(), times))
}

/// Речь для модели: моно, маленький файл.
pub fn speech(path: &Path, from_ms: u64, to_ms: u64) -> Result<Vec<u8>> {
    let output = Command::new(tool("ffmpeg"))
        .args(["-v", "error", "-nostdin", "-ss", &seconds(from_ms), "-t"])
        .arg(seconds(to_ms.saturating_sub(from_ms)))
        .arg("-i")
        .arg(path)
        .args(["-vn", "-ac", "1", "-ar", "16000", "-f", "wav", "-"])
        .output()?;
    if output.stdout.len() < 1000 {
        bail!("в этом файле нет звука");
    }
    Ok(output.stdout)
}

/// Громкость по отрезкам, от 0 до 1.
pub fn wave(path: &Path, points: usize) -> Vec<f32> {
    let samples = read_sound(path).unwrap_or_default();
    let step = samples.len().div_ceil(points).max(1);
    let peaks: Vec<f32> =
        samples.chunks(step).map(|part| part.iter().fold(0f32, |top, v| top.max(v.abs()))).collect();
    let top = peaks.iter().fold(0.001f32, |top, v| top.max(*v));
    peaks.into_iter().map(|peak| peak / top).collect()
}

/// Играет, пока жив возвращённый отправитель. Нет звука или колонок — часы идут сами.
fn start_sound(
    sound: Arc<OnceLock<Vec<f32>>>,
    from_ms: u64,
    clock: Arc<Clock>,
    filled: Receiver<()>,
) -> Sender<()> {
    let (stop, stopped) = channel::<()>();
    std::thread::spawn(move || {
        let is_silent = sound.wait().is_empty();
        // Канал закрывается, когда набран запас кадров или ролик кончился. Без запаса звук убегает вперёд.
        let _ = filled.recv();
        if stopped.try_recv() == Err(TryRecvError::Disconnected) {
            return;
        }
        let stream = if is_silent { None } else { open_speaker(sound, from_ms, clock.clone()).ok() };
        if stream.is_none() {
            clock.correct(0);
        }
        let _ = stopped.recv();
    });
    stop
}

fn open_speaker(sound: Arc<OnceLock<Vec<f32>>>, from_ms: u64, clock: Arc<Clock>) -> Result<cpal::Stream> {
    let device = cpal::default_host().default_output_device().context("нет колонок")?;
    let config =
        cpal::StreamConfig { channels: 2, sample_rate: SAMPLE_RATE, buffer_size: cpal::BufferSize::Default };
    let start = (from_ms * u64::from(SAMPLE_RATE) / 1000) as usize * 2;
    let mut next = start;
    let stream = device.build_output_stream(
        config,
        move |out: &mut [f32], info: &cpal::OutputCallbackInfo| {
            let time = info.timestamp();
            let latency = time.playback.duration_since(time.callback).as_micros() as i64;
            let given = ((next - start) / 2) as i64 * 1_000_000 / i64::from(SAMPLE_RATE);
            clock.correct(given - latency);
            let samples = sound.get().map_or(&[][..], Vec::as_slice);
            for value in out {
                *value = samples.get(next).copied().unwrap_or(0.0);
                next += 1;
            }
        },
        |error| tracing::warn!(%error, "звук"),
        None,
    )?;
    stream.play()?;
    Ok(stream)
}

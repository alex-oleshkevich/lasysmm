use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};

/// Речи для распознавания хватает, и пять минут занимают меньше 10 МБ.
const RATE: u32 = 16_000;
const LIMIT_SECONDS: usize = 300;
/// Кадров по 30 мс: тишина такой длины кончает фразу (0,7 с), а короче этой речи фразы нет.
const PAUSE_FRAMES: usize = 23;
const SPEECH_FRAMES: usize = 8;

#[derive(Default)]
struct Heard {
    samples: Vec<f32>,
    /// Сколько уже ушло фразами: предел записи общий.
    taken: usize,
}

/// Пишет с микрофона, пока жив.
pub struct Recorder {
    stream: cpal::Stream,
    heard: Arc<Mutex<Heard>>,
    rate: u32,
    is_gone: Arc<AtomicBool>,
}

impl Recorder {
    pub fn start() -> Result<Self> {
        let device = cpal::default_host().default_input_device().context("Микрофон не найден")?;
        let supported = device.default_input_config().context("Микрофон не открылся")?;
        let (format, config) = (supported.sample_format(), supported.config());
        let heard = Arc::new(Mutex::new(Heard::default()));
        let is_gone = Arc::new(AtomicBool::new(false));
        let stream = match format {
            SampleFormat::F32 => listen::<f32>(&device, config, heard.clone(), is_gone.clone()),
            SampleFormat::I16 => listen::<i16>(&device, config, heard.clone(), is_gone.clone()),
            SampleFormat::I32 => listen::<i32>(&device, config, heard.clone(), is_gone.clone()),
            SampleFormat::U16 => listen::<u16>(&device, config, heard.clone(), is_gone.clone()),
            SampleFormat::U8 => listen::<u8>(&device, config, heard.clone(), is_gone.clone()),
            _ => bail!("Микрофон пишет в незнакомом формате"),
        }?;
        stream.play().context("Микрофон не открылся")?;
        Ok(Self { stream, heard, rate: config.sample_rate, is_gone })
    }

    /// Дальше предела запись не растёт, а без микрофона не растёт вовсе: пора заканчивать.
    pub fn is_over(&self) -> bool {
        if self.is_gone.load(Ordering::Relaxed) {
            return true;
        }
        let heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        heard.taken + heard.samples.len() >= self.rate as usize * LIMIT_SECONDS
    }

    /// Законченная паузой фраза. Из записи она уходит: второй раз за неё не платят.
    pub fn take_phrase(&self) -> Option<Vec<u8>> {
        if self.is_gone.load(Ordering::Relaxed) {
            return None;
        }
        let mut heard = self.heard.lock().unwrap_or_else(PoisonError::into_inner);
        let end = phrase_end(&heard.samples, self.rate)?;
        let phrase: Vec<f32> = heard.samples.drain(..end).collect();
        heard.taken += phrase.len();
        drop(heard);
        Some(wav(&phrase, self.rate))
    }

    /// Остаток после взятых фраз. Тишину не отдаёт: за неё пришлось бы платить.
    /// `None` — после последней фразы ничего не сказано.
    pub fn finish(self) -> Result<Option<Vec<u8>>> {
        drop(self.stream);
        // Обрывок разбирать нельзя: человек заплатил бы за половину фразы и не заметил.
        if self.is_gone.load(Ordering::Relaxed) {
            bail!("Микрофон отключился. Подключите его и скажите ещё раз");
        }
        let heard = std::mem::take(&mut *self.heard.lock().unwrap_or_else(PoisonError::into_inner));
        if heard.taken > 0 {
            let is_said = loud(&heard.samples, self.rate).iter().filter(|loud| **loud).count() >= 4;
            return Ok(is_said.then(|| wav(&heard.samples, self.rate)));
        }
        let is_short = heard.samples.len() < self.rate as usize / 3;
        if is_short || heard.samples.iter().all(|sample| sample.abs() < 0.01) {
            bail!("Ничего не слышно. Проверьте микрофон и скажите ещё раз");
        }
        Ok(Some(wav(&heard.samples, self.rate)))
    }
}

fn frame(rate: u32) -> usize {
    (rate as usize * 30 / 1000).max(1)
}

/// Где в кадрах по 30 мс говорят. Порог поднимается над шумом комнаты.
fn loud(samples: &[f32], rate: u32) -> Vec<bool> {
    let levels: Vec<f32> = samples
        .chunks(frame(rate))
        .map(|part| (part.iter().map(|sample| sample * sample).sum::<f32>() / part.len() as f32).sqrt())
        .collect();
    let mut sorted = levels.clone();
    sorted.sort_by(f32::total_cmp);
    let noise = sorted.get(sorted.len() / 10).copied().unwrap_or_default();
    let threshold = (noise * 3.0).clamp(0.01, 0.05);
    levels.iter().map(|level| *level > threshold).collect()
}

/// Где отрезать фразу: после речи уже стоит пауза.
fn phrase_end(samples: &[f32], rate: u32) -> Option<usize> {
    let loud = loud(samples, rate);
    let speech = loud.iter().rposition(|loud| *loud)? + 1;
    let said = loud.iter().filter(|loud| **loud).count();
    if loud.len() - speech < PAUSE_FRAMES || said < SPEECH_FRAMES {
        return None;
    }
    Some(((speech + PAUSE_FRAMES / 2) * frame(rate)).min(samples.len()))
}

/// Несколько записей одного микрофона в одну: для «Повторить».
pub fn join(parts: impl IntoIterator<Item = Vec<u8>>) -> Vec<u8> {
    let mut parts = parts.into_iter();
    let mut file = parts.next().unwrap_or_default();
    for part in parts {
        file.extend_from_slice(part.get(44..).unwrap_or_default());
    }
    if file.len() >= 44 {
        let size = file.len() as u32 - 44;
        file[4..8].copy_from_slice(&(36 + size).to_le_bytes());
        file[40..44].copy_from_slice(&size.to_le_bytes());
    }
    file
}

fn listen<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    heard: Arc<Mutex<Heard>>,
    is_gone: Arc<AtomicBool>,
) -> Result<cpal::Stream>
where
    T: SizedSample,
    f32: FromSample<T>,
{
    let channels = usize::from(config.channels.max(1));
    let limit = config.sample_rate as usize * LIMIT_SECONDS;
    let stream = device.build_input_stream(
        config,
        move |data: &[T], _: &cpal::InputCallbackInfo| {
            let mut heard = heard.lock().unwrap_or_else(PoisonError::into_inner);
            let room = limit.saturating_sub(heard.taken + heard.samples.len());
            heard.samples.extend(data.chunks(channels).take(room).map(|frame| {
                frame.iter().map(|sample| sample.to_sample::<f32>()).sum::<f32>() / frame.len() as f32
            }));
        },
        move |error| {
            // Остальные сбои записи не обрывают.
            if matches!(error.kind(), ErrorKind::DeviceNotAvailable | ErrorKind::StreamInvalidated) {
                is_gone.store(true, Ordering::Relaxed);
            }
            tracing::warn!(%error, "микрофон");
        },
        None,
    );
    stream.context("Микрофон не открылся")
}

/// Моно, 16 бит.
fn wav(samples: &[f32], from: u32) -> Vec<u8> {
    let rate = RATE.min(from);
    let step = f64::from(from) / f64::from(rate);
    let count = (samples.len() as f64 / step) as usize;
    let size = count as u32 * 2;
    let mut file = Vec::with_capacity(44 + size as usize);
    file.extend_from_slice(b"RIFF");
    file.extend_from_slice(&(36 + size).to_le_bytes());
    file.extend_from_slice(b"WAVEfmt ");
    file.extend_from_slice(&16u32.to_le_bytes());
    file.extend_from_slice(&[1, 0, 1, 0]);
    file.extend_from_slice(&rate.to_le_bytes());
    file.extend_from_slice(&(rate * 2).to_le_bytes());
    file.extend_from_slice(&[2, 0, 16, 0]);
    file.extend_from_slice(b"data");
    file.extend_from_slice(&size.to_le_bytes());
    for i in 0..count {
        let start = (i as f64 * step) as usize;
        let end = (((i + 1) as f64 * step) as usize).clamp(start + 1, samples.len());
        let part = &samples[start..end];
        let mean = part.iter().sum::<f32>() / part.len() as f32;
        file.extend_from_slice(&((mean.clamp(-1.0, 1.0) * 32767.0) as i16).to_le_bytes());
    }
    file
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn phrase_is_cut_at_a_pause_and_silence_is_not_sent() {
        let speech = vec![0.2; RATE as usize];
        let silence = vec![0.0; RATE as usize];
        assert_eq!(phrase_end(&silence, RATE), None);
        assert_eq!(phrase_end(&speech, RATE), None);
        let said: Vec<f32> = [speech, silence].concat();
        let end = phrase_end(&said, RATE).unwrap();
        // Речь уходит целиком, а в остатке только тишина.
        assert!(end >= RATE as usize && end < said.len());
        assert_eq!(phrase_end(&said[end..], RATE), None);
        let whole = wav(&said, RATE);
        assert_eq!(join([wav(&said[..end], RATE), wav(&said[end..], RATE)]), whole);
    }
}

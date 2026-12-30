use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use anyhow::{Context, Result, bail};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{ErrorKind, FromSample, SampleFormat, SizedSample};

/// Речи для распознавания хватает, и пять минут занимают меньше 10 МБ.
const RATE: u32 = 16_000;
const LIMIT_SECONDS: usize = 300;

/// Пишет с микрофона, пока жив.
pub struct Recorder {
    stream: cpal::Stream,
    heard: Arc<Mutex<Vec<f32>>>,
    rate: u32,
    is_gone: Arc<AtomicBool>,
}

impl Recorder {
    pub fn start() -> Result<Self> {
        let device = cpal::default_host().default_input_device().context("Микрофон не найден")?;
        let supported = device.default_input_config().context("Микрофон не открылся")?;
        let (format, config) = (supported.sample_format(), supported.config());
        let heard = Arc::new(Mutex::new(Vec::new()));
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
        heard.len() >= self.rate as usize * LIMIT_SECONDS
    }

    /// WAV для модели. Тишину не отдаёт: за неё пришлось бы платить.
    pub fn finish(self) -> Result<Vec<u8>> {
        drop(self.stream);
        // Обрывок разбирать нельзя: человек заплатил бы за половину фразы и не заметил.
        if self.is_gone.load(Ordering::Relaxed) {
            bail!("Микрофон отключился. Подключите его и скажите ещё раз");
        }
        let heard = std::mem::take(&mut *self.heard.lock().unwrap_or_else(PoisonError::into_inner));
        let is_short = heard.len() < self.rate as usize / 3;
        if is_short || heard.iter().all(|sample| sample.abs() < 0.01) {
            bail!("Ничего не слышно. Проверьте микрофон и скажите ещё раз");
        }
        Ok(wav(&heard, self.rate))
    }
}

fn listen<T>(
    device: &cpal::Device,
    config: cpal::StreamConfig,
    heard: Arc<Mutex<Vec<f32>>>,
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
            let room = limit.saturating_sub(heard.len());
            heard.extend(data.chunks(channels).take(room).map(|frame| {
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

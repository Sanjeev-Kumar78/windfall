//! Push-to-talk: record from the default microphone, then transcribe with any
//! Whisper-compatible endpoint (cloud or local). The microphone is open only
//! while recording.

use anyhow::{anyhow, Result};
use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use parking_lot::Mutex;
use std::sync::Arc;

pub struct Recorder {
    stream: cpal::Stream,
    samples: Arc<Mutex<Vec<f32>>>,
    rate: u32,
}

impl Recorder {
    pub fn start() -> Result<Recorder> {
        let host = cpal::default_host();
        let dev = host.default_input_device().ok_or_else(|| anyhow!("no microphone found"))?;
        let cfg = dev.default_input_config()?;
        let rate = cfg.sample_rate().0;
        let channels = cfg.channels() as usize;
        let samples = Arc::new(Mutex::new(Vec::<f32>::with_capacity(rate as usize * 30)));
        let s2 = samples.clone();
        let err = |e| tracing::warn!("microphone: {e}");
        let stream = match cfg.sample_format() {
            cpal::SampleFormat::F32 => dev.build_input_stream(
                &cfg.into(),
                move |data: &[f32], _: &_| {
                    let mut s = s2.lock();
                    for frame in data.chunks(channels) {
                        s.push(frame.iter().sum::<f32>() / channels as f32);
                    }
                },
                err,
                None,
            )?,
            cpal::SampleFormat::I16 => dev.build_input_stream(
                &cfg.into(),
                move |data: &[i16], _: &_| {
                    let mut s = s2.lock();
                    for frame in data.chunks(channels) {
                        s.push(frame.iter().map(|&v| v as f32 / 32768.0).sum::<f32>() / channels as f32);
                    }
                },
                err,
                None,
            )?,
            other => return Err(anyhow!("unsupported microphone format {other:?}")),
        };
        stream.play()?;
        Ok(Recorder { stream, samples, rate })
    }

    /// Stop and return a 16-bit mono WAV.
    pub fn finish(self) -> Result<Vec<u8>> {
        drop(self.stream);
        let samples = std::mem::take(&mut *self.samples.lock());
        if samples.len() < (self.rate as usize / 4) {
            return Err(anyhow!("recording too short"));
        }
        let spec = hound::WavSpec { channels: 1, sample_rate: self.rate, bits_per_sample: 16, sample_format: hound::SampleFormat::Int };
        let mut buf = std::io::Cursor::new(Vec::new());
        {
            let mut w = hound::WavWriter::new(&mut buf, spec)?;
            for s in samples {
                w.write_sample((s.clamp(-1.0, 1.0) * 32767.0) as i16)?;
            }
            w.finalize()?;
        }
        Ok(buf.into_inner())
    }
}

pub fn transcribe(cfg: &windfall_core::Config, wav: Vec<u8>) -> Result<String> {
    windfall_llm::stt::transcribe(&cfg.voice.stt, &cfg.voice.language, wav, &crate::key_lookup)
}

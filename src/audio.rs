//! Host sound output (cpal). The emulator produces interleaved stereo
//! samples at 44.1 kHz; this module resamples them to whatever the host
//! sound device wants and keeps the latency small.

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, SizedSample};
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};

const SRC_RATE: f64 = 44_100.0;

struct Shared {
    queue: VecDeque<f32>,
    /// waiting for enough samples before (re)starting playback
    buffering: bool,
}

pub struct Audio {
    _stream: cpal::Stream,
    shared: Arc<Mutex<Shared>>,
}

impl Audio {
    /// Open the default output device. Returns None when there is no sound.
    pub fn open() -> Option<Audio> {
        let host = cpal::default_host();
        let device = host.default_output_device()?;
        let supported = device.default_output_config().ok()?;
        let format = supported.sample_format();
        let config: cpal::StreamConfig = supported.into();
        let shared = Arc::new(Mutex::new(Shared { queue: VecDeque::with_capacity(44_100), buffering: true }));
        let stream = match format {
            cpal::SampleFormat::F32 => build::<f32>(&device, &config, shared.clone()),
            cpal::SampleFormat::I16 => build::<i16>(&device, &config, shared.clone()),
            cpal::SampleFormat::U16 => build::<u16>(&device, &config, shared.clone()),
            cpal::SampleFormat::I32 => build::<i32>(&device, &config, shared.clone()),
            cpal::SampleFormat::F64 => build::<f64>(&device, &config, shared.clone()),
            cpal::SampleFormat::U8 => build::<u8>(&device, &config, shared.clone()),
            _ => None,
        }?;
        stream.play().ok()?;
        Some(Audio { _stream: stream, shared })
    }

    /// Queue interleaved stereo samples (44.1 kHz).
    pub fn push(&self, samples: &[f32]) {
        let Ok(mut s) = self.shared.lock() else { return };
        s.queue.extend(samples.iter().copied());
        // keep the latency bounded: never more than ~150 ms queued
        let max = (SRC_RATE * 0.15) as usize * 2;
        if s.queue.len() > max {
            let target = (SRC_RATE * 0.07) as usize * 2;
            let drop = (s.queue.len() - target) & !1;
            s.queue.drain(..drop);
        }
    }

    /// Stereo frames waiting to be played.
    pub fn queued(&self) -> usize {
        self.shared.lock().map(|s| s.queue.len() / 2).unwrap_or(0)
    }
}

fn build<T>(device: &cpal::Device, config: &cpal::StreamConfig, shared: Arc<Mutex<Shared>>) -> Option<cpal::Stream>
where
    T: SizedSample + FromSample<f32> + Send + 'static,
{
    let channels = config.channels as usize;
    let step = SRC_RATE / config.sample_rate as f64;
    let mut pos = 0.0f64;
    let mut prev = (0.0f32, 0.0f32);
    let mut cur = (0.0f32, 0.0f32);
    let mut hold = (0.0f32, 0.0f32);
    let start_level = (SRC_RATE * 0.04) as usize * 2;
    device
        .build_output_stream(
            config.clone(),
            move |data: &mut [T], _: &cpal::OutputCallbackInfo| {
                let Ok(mut s) = shared.lock() else {
                    data.iter_mut().for_each(|x| *x = <T as cpal::Sample>::EQUILIBRIUM);
                    return;
                };
                if s.buffering && s.queue.len() >= start_level {
                    s.buffering = false;
                }
                for frame in data.chunks_mut(channels) {
                    let (l, r) = if s.buffering {
                        // fade whatever was playing to silence (no clicks)
                        hold.0 *= 0.995;
                        hold.1 *= 0.995;
                        hold
                    } else {
                        pos += step;
                        while pos >= 1.0 {
                            pos -= 1.0;
                            prev = cur;
                            match (s.queue.pop_front(), s.queue.pop_front()) {
                                (Some(a), Some(b)) => cur = (a, b),
                                _ => {
                                    s.buffering = true;
                                    break;
                                }
                            }
                        }
                        let t = pos as f32;
                        let v = (prev.0 + (cur.0 - prev.0) * t, prev.1 + (cur.1 - prev.1) * t);
                        hold = v;
                        v
                    };
                    match frame.len() {
                        1 => frame[0] = T::from_sample((l + r) * 0.5),
                        _ => {
                            frame[0] = T::from_sample(l);
                            frame[1] = T::from_sample(r);
                            for x in frame.iter_mut().skip(2) {
                                *x = T::from_sample(0.0f32);
                            }
                        }
                    }
                }
            },
            |e| eprintln!("p3230: audio: {e}"),
            None,
        )
        .ok()
}

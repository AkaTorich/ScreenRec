// Sound: what the computer plays (WASAPI loopback of the default output) and the default microphone.
// Each source is turned into 48 kHz stereo in its own callback and queued; the mixer takes from the queues
// exactly as many samples as the recording clock has advanced. A source that has nothing (loopback during
// silence sends no data at all) gives silence; a queue that runs dry waits for a small cushion before it
// plays again, and one that grows too long (clock drift of the device) is trimmed.
use std::collections::VecDeque;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};

use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
use cpal::{FromSample, Sample, SampleFormat, SizedSample};
use serde::Serialize;

pub const RATE: u32 = 48_000;
/// Mixer runs this far behind the clock, so the queues hold a little.
pub const LATENCY: f64 = 0.12;
const REFILL: usize = (RATE as usize) * 5 / 100; // 50 ms
const TOO_LONG: usize = (RATE as usize) * 35 / 100; // 350 ms
const TRIM_TO: usize = (RATE as usize) * 10 / 100; // 100 ms

#[derive(Serialize, Clone, Default)]
pub struct Devices {
    pub output: Option<String>,
    pub input: Option<String>,
}

pub fn devices() -> Devices {
    let host = cpal::default_host();
    #[allow(deprecated)]
    Devices {
        output: host.default_output_device().and_then(|d| d.name().ok()),
        input: host.default_input_device().and_then(|d| d.name().ok()),
    }
}

/// Peak level 0…1000 of the last mixed block, per source.
#[derive(Default)]
pub struct Level(AtomicU32);

impl Level {
    pub fn get(&self) -> f64 {
        self.0.load(Ordering::Relaxed) as f64 / 1000.0
    }
    fn set(&self, v: f64) {
        self.0.store((v.clamp(0.0, 1.0) * 1000.0) as u32, Ordering::Relaxed);
    }
}

pub struct Source {
    queue: Arc<Mutex<VecDeque<i16>>>,
    ready: bool,
    pub level: Arc<Level>,
    pub gain: f32,
    _stream: cpal::Stream,
}

impl Source {
    /// `loopback` — what the default output plays; otherwise the default microphone.
    pub fn open(loopback: bool, level: Arc<Level>) -> Result<Source, String> {
        let host = cpal::default_host();
        let (device, config) = if loopback {
            let d = host.default_output_device().ok_or("no sound output device")?;
            let c = d.default_output_config().map_err(|e| format!("sound output: {e}"))?;
            (d, c)
        } else {
            let d = host.default_input_device().ok_or("no microphone")?;
            let c = d.default_input_config().map_err(|e| format!("microphone: {e}"))?;
            (d, c)
        };
        let queue = Arc::new(Mutex::new(VecDeque::<i16>::with_capacity(RATE as usize)));
        let fmt = config.sample_format();
        let cfg: cpal::StreamConfig = config.into();
        let stream = match fmt {
            SampleFormat::F32 => build::<f32>(&device, &cfg, queue.clone()),
            SampleFormat::I16 => build::<i16>(&device, &cfg, queue.clone()),
            SampleFormat::I32 => build::<i32>(&device, &cfg, queue.clone()),
            SampleFormat::U16 => build::<u16>(&device, &cfg, queue.clone()),
            SampleFormat::F64 => build::<f64>(&device, &cfg, queue.clone()),
            other => Err(format!("sample format {other} is not supported")),
        }?;
        stream.play().map_err(|e| format!("cannot start sound capture: {e}"))?;
        Ok(Source { queue, ready: false, level, gain: 1.0, _stream: stream })
    }

    /// Drops what came in (pause).
    pub fn clear(&mut self) {
        self.queue.lock().unwrap().clear();
        self.ready = false;
    }

    /// Adds `frames` stereo frames into `mix`.
    pub fn mix_into(&mut self, mix: &mut [i32], frames: usize) {
        let mut q = self.queue.lock().unwrap();
        let have = q.len() / 2;
        if have > TOO_LONG {
            let cut = (have - TRIM_TO) * 2;
            q.drain(..cut);
        }
        let have = q.len() / 2;
        if !self.ready && have >= REFILL {
            self.ready = true;
        }
        let mut peak = 0i32;
        if self.ready {
            let n = have.min(frames);
            for (k, s) in q.drain(..n * 2).enumerate() {
                let v = (s as f32 * self.gain) as i32;
                peak = peak.max(v.abs());
                mix[k] += v;
            }
            if n < frames {
                self.ready = false;
            }
        }
        self.level.set(peak as f64 / 32768.0);
    }
}

fn build<T>(device: &cpal::Device, cfg: &cpal::StreamConfig, queue: Arc<Mutex<VecDeque<i16>>>) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = cfg.channels.max(1) as usize;
    let from = sample_rate(cfg) as f64;
    let step = from / RATE as f64;
    // linear resampler state: position between the previous and the current input frame
    let mut pos = 0.0f64;
    let mut prev = [0f32; 2];
    let mut out: Vec<i16> = Vec::new();
    device
        .build_input_stream(
            cfg,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                out.clear();
                for f in data.chunks_exact(channels) {
                    let l = f32::from_sample(f[0]);
                    let r = if channels > 1 { f32::from_sample(f[1]) } else { l };
                    let cur = [l, r];
                    while pos < 1.0 {
                        for c in 0..2 {
                            let v = prev[c] + (cur[c] - prev[c]) * pos as f32;
                            out.push((v.clamp(-1.0, 1.0) * 32767.0) as i16);
                        }
                        pos += step;
                    }
                    pos -= 1.0;
                    prev = cur;
                }
                let mut q = queue.lock().unwrap();
                q.extend(out.iter().copied());
                // never hold more than two seconds (the mixer is stopped or stuck)
                let max = RATE as usize * 4;
                if q.len() > max {
                    let cut = q.len() - max;
                    q.drain(..cut);
                }
            },
            |e| eprintln!("sound capture: {e}"),
            None,
        )
        .map_err(|e| format!("cannot open sound capture: {e}"))
}

#[allow(clippy::useless_conversion)]
fn sample_rate(cfg: &cpal::StreamConfig) -> u32 {
    let r = cfg.sample_rate;
    u32::from(r.0)
}

/// Mixes `frames` stereo frames from every source into i16.
pub fn mix(sources: &mut [Source], frames: usize) -> Vec<i16> {
    let mut acc = vec![0i32; frames * 2];
    for s in sources.iter_mut() {
        s.mix_into(&mut acc, frames);
    }
    acc.into_iter().map(|v| v.clamp(-32768, 32767) as i16).collect()
}

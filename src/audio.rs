// Sound sources. Each is one of:
//  • what a Windows output plays (WASAPI loopback),
//  • a Windows input (microphone),
//  • one or two input channels of an ASIO sound card (with the `asio` feature). ASIO has no loopback of
//    its own: what programs send to the card's outputs comes back on the driver's loopback inputs, if the
//    card has them (they are named so in the channel list).
// Two sources on one ASIO card share one stream: ASIO lets a program open a driver once.
// Each source is turned into 48 kHz stereo in the device callback and queued; the mixer takes from the
// queues exactly as many samples as the recording clock has advanced. A source that has nothing (loopback
// during silence sends no data at all) gives silence; a queue that runs dry waits for a small cushion before
// it plays again, and one that grows too long (clock drift of the device) is trimmed.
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

type Queue = Arc<Mutex<VecDeque<i16>>>;

// ── devices ──

#[derive(Serialize, Clone, Default)]
pub struct AsioCard {
    pub name: String,
    /// names of the input channels, as the driver gives them
    pub inputs: Vec<String>,
    /// why it could not be asked (busy in another program, no hardware)
    pub error: Option<String>,
}

#[derive(Serialize, Clone, Default)]
#[serde(rename_all = "camelCase")]
pub struct Devices {
    /// default output and input
    pub output: Option<String>,
    pub input: Option<String>,
    pub outputs: Vec<String>,
    pub inputs: Vec<String>,
    pub asio: Vec<AsioCard>,
    /// this build can open ASIO
    pub asio_built: bool,
}

/// What a source records. Ids from the window:
/// `` — the default (output for system sound, input for the microphone), `o:<name>` — loopback of an output,
/// `w:<name>` — a Windows input, `a:<left>:<right>:<driver>` — ASIO input channels counted from 0.
#[derive(Clone, Debug, PartialEq)]
pub enum Pick {
    Loopback(Option<String>),
    Input(Option<String>),
    Asio { driver: String, left: u16, right: u16 },
}

impl Pick {
    pub fn parse(id: &str, loopback_by_default: bool) -> Pick {
        if let Some(rest) = id.strip_prefix("a:") {
            let mut it = rest.splitn(3, ':');
            let left = it.next().and_then(|v| v.parse().ok());
            let right = it.next().and_then(|v| v.parse().ok());
            if let (Some(left), Some(right), Some(driver)) = (left, right, it.next()) {
                return Pick::Asio { driver: driver.to_string(), left, right };
            }
        }
        if let Some(name) = id.strip_prefix("o:") {
            return Pick::Loopback(Some(name.to_string()));
        }
        if let Some(name) = id.strip_prefix("w:") {
            return Pick::Input(Some(name.to_string()));
        }
        if loopback_by_default { Pick::Loopback(None) } else { Pick::Input(None) }
    }
}

#[allow(deprecated)]
fn name_of(d: &cpal::Device) -> Option<String> {
    d.name().ok()
}

fn find(list: Result<impl Iterator<Item = cpal::Device>, cpal::DevicesError>, want: &str) -> Option<cpal::Device> {
    list.ok()?.find(|d| name_of(d).as_deref() == Some(want))
}

pub fn devices() -> Devices {
    let host = cpal::default_host();
    Devices {
        output: host.default_output_device().and_then(|d| name_of(&d)),
        input: host.default_input_device().and_then(|d| name_of(&d)),
        outputs: host.output_devices().map(|ds| ds.filter_map(|d| name_of(&d)).collect()).unwrap_or_default(),
        inputs: host.input_devices().map(|ds| ds.filter_map(|d| name_of(&d)).collect()).unwrap_or_default(),
        asio: asio_cards(),
        asio_built: cfg!(feature = "asio"),
    }
}

/// Every ASIO driver is loaded in turn (ASIO keeps one at a time) and asked for its input channels.
#[cfg(feature = "asio")]
fn asio_cards() -> Vec<AsioCard> {
    com_on_this_thread();
    let Ok(host) = cpal::host_from_id(cpal::HostId::Asio) else { return Vec::new() };
    let Ok(devs) = host.devices() else { return Vec::new() };
    let mut out = Vec::new();
    for d in devs {
        let Some(name) = name_of(&d) else { continue };
        let card = match d.default_input_config() {
            Ok(c) => AsioCard { inputs: (0..c.channels()).map(asio_channel_name).collect(), name, error: None },
            Err(e) => AsioCard { name, inputs: Vec::new(), error: Some(e.to_string()) },
        };
        out.push(card);
        drop(d);
    }
    out
}

#[cfg(feature = "asio")]
fn asio_channel_name(ch: u16) -> String {
    use asio_sys::bindings::asio_import as ai;
    let mut info = ai::ASIOChannelInfo { channel: ch as i32, isInput: 1, isActive: 0, channelGroup: 0, type_: 0, name: [0; 32] };
    let ok = unsafe { ai::ASIOGetChannelInfo(&mut info) } == 0;
    let raw: Vec<u8> = info.name.iter().take_while(|&&c| c != 0).map(|&c| c as u8).collect();
    let name = String::from_utf8_lossy(&raw).trim().to_string();
    if ok && !name.is_empty() { name } else { format!("IN {}", ch + 1) }
}

#[cfg(not(feature = "asio"))]
fn asio_cards() -> Vec<AsioCard> {
    Vec::new()
}

// ── sources ──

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
    queue: Queue,
    ready: bool,
    pub level: Arc<Level>,
    pub gain: f32,
    /// the device stream; a second source on the same ASIO card has none of its own
    _stream: Option<cpal::Stream>,
}

/// Channels of the device stream that make one source's left and right.
#[derive(Clone, Copy)]
struct Tap {
    left: usize,
    right: usize,
}

/// Opens every pick; the answers come in the same order. Picks on one ASIO card share a stream.
pub fn open_all(picks: &[(Pick, Arc<Level>)]) -> Vec<Result<Source, String>> {
    let mut out: Vec<Option<Result<Source, String>>> = picks.iter().map(|_| None).collect();
    for i in 0..picks.len() {
        if out[i].is_some() {
            continue;
        }
        let group: Vec<usize> = match &picks[i].0 {
            Pick::Asio { driver, .. } => (i..picks.len())
                .filter(|&j| matches!(&picks[j].0, Pick::Asio { driver: d, .. } if d == driver))
                .collect(),
            _ => vec![i],
        };
        match open_group(&group.iter().map(|&j| &picks[j]).collect::<Vec<_>>()) {
            Ok(sources) => {
                for (j, s) in group.iter().zip(sources) {
                    out[*j] = Some(Ok(s));
                }
            }
            Err(e) => {
                for j in group {
                    out[j] = Some(Err(e.clone()));
                }
            }
        }
    }
    out.into_iter().map(|o| o.unwrap_or_else(|| Err("not opened".into()))).collect()
}

fn open_group(picks: &[&(Pick, Arc<Level>)]) -> Result<Vec<Source>, String> {
    let host = cpal::default_host();
    let (device, config, taps) = match &picks[0].0 {
        Pick::Loopback(name) => {
            let d = match name {
                Some(n) => find(host.output_devices(), n).ok_or_else(|| format!("output «{n}» is not there"))?,
                None => host.default_output_device().ok_or("no sound output device")?,
            };
            let c = d.default_output_config().map_err(|e| format!("sound output: {e}"))?;
            (d, c, vec![Tap { left: 0, right: 1 }])
        }
        Pick::Input(name) => {
            let d = match name {
                Some(n) => find(host.input_devices(), n).ok_or_else(|| format!("input «{n}» is not there"))?,
                None => host.default_input_device().ok_or("no microphone")?,
            };
            let c = d.default_input_config().map_err(|e| format!("microphone: {e}"))?;
            (d, c, vec![Tap { left: 0, right: 1 }])
        }
        Pick::Asio { driver, .. } => {
            let (d, c) = open_asio(driver)?;
            let have = c.channels() as usize;
            let mut taps = Vec::new();
            for p in picks {
                if let Pick::Asio { left, right, .. } = &p.0 {
                    let (l, r) = (*left as usize, *right as usize);
                    if l.max(r) >= have {
                        return Err(format!("ASIO {driver} has {have} inputs"));
                    }
                    taps.push(Tap { left: l, right: r });
                }
            }
            (d, c, taps)
        }
    };
    let fmt = config.sample_format();
    let mut cfg: cpal::StreamConfig = config.into();
    if matches!(picks[0].0, Pick::Asio { .. }) {
        // ASIO opens the first N inputs: as many as the highest channel asked for
        cfg.channels = taps.iter().map(|t| t.left.max(t.right) + 1).max().unwrap_or(2) as u16;
    }
    let queues: Vec<Queue> = taps.iter().map(|_| Arc::new(Mutex::new(VecDeque::with_capacity(RATE as usize)))).collect();
    let wire: Vec<(Tap, Queue)> = taps.iter().copied().zip(queues.iter().cloned()).collect();
    let stream = match fmt {
        SampleFormat::F32 => build::<f32>(&device, &cfg, wire),
        SampleFormat::I16 => build::<i16>(&device, &cfg, wire),
        SampleFormat::I32 => build::<i32>(&device, &cfg, wire),
        SampleFormat::U16 => build::<u16>(&device, &cfg, wire),
        SampleFormat::F64 => build::<f64>(&device, &cfg, wire),
        other => Err(format!("sample format {other} is not supported")),
    }?;
    stream.play().map_err(|e| format!("cannot start sound capture: {e}"))?;
    let mut stream = Some(stream);
    Ok(queues
        .into_iter()
        .zip(picks)
        .map(|(queue, p)| Source { queue, ready: false, level: p.1.clone(), gain: 1.0, _stream: stream.take() })
        .collect())
}

/// ASIO drivers are apartment COM objects: the thread that loads one needs a single-threaded apartment
/// (as cpal sets up for WASAPI too).
#[cfg(feature = "asio")]
fn com_on_this_thread() {
    use windows_sys::Win32::System::Com::{CoInitializeEx, COINIT_APARTMENTTHREADED};
    // already set on this thread (in either mode) is fine too
    unsafe { CoInitializeEx(std::ptr::null(), COINIT_APARTMENTTHREADED as u32) };
}

#[cfg(feature = "asio")]
fn open_asio(driver: &str) -> Result<(cpal::Device, cpal::SupportedStreamConfig), String> {
    com_on_this_thread();
    let host = cpal::host_from_id(cpal::HostId::Asio).map_err(|e| format!("ASIO: {e}"))?;
    let d = find(host.devices(), driver).ok_or_else(|| format!("ASIO driver «{driver}» did not open"))?;
    let c = d.default_input_config().map_err(|e| format!("ASIO {driver}: {e}"))?;
    Ok((d, c))
}

#[cfg(not(feature = "asio"))]
fn open_asio(_: &str) -> Result<(cpal::Device, cpal::SupportedStreamConfig), String> {
    Err("this build has no ASIO".into())
}

impl Source {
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

/// Linear resampler of one tap: position between the previous and the current input frame.
struct Resampler {
    tap: Tap,
    queue: Queue,
    pos: f64,
    prev: [f32; 2],
    out: Vec<i16>,
}

fn build<T>(device: &cpal::Device, cfg: &cpal::StreamConfig, wire: Vec<(Tap, Queue)>) -> Result<cpal::Stream, String>
where
    T: SizedSample + Send + 'static,
    f32: FromSample<T>,
{
    let channels = cfg.channels.max(1) as usize;
    let step = sample_rate(cfg) as f64 / RATE as f64;
    let mut taps: Vec<Resampler> = wire
        .into_iter()
        .map(|(tap, queue)| Resampler {
            tap: Tap { left: tap.left.min(channels - 1), right: tap.right.min(channels - 1) },
            queue,
            pos: 0.0,
            prev: [0.0; 2],
            out: Vec::new(),
        })
        .collect();
    device
        .build_input_stream(
            cfg,
            move |data: &[T], _: &cpal::InputCallbackInfo| {
                for t in taps.iter_mut() {
                    t.out.clear();
                    for f in data.chunks_exact(channels) {
                        let cur = [f32::from_sample(f[t.tap.left]), f32::from_sample(f[t.tap.right])];
                        while t.pos < 1.0 {
                            for c in 0..2 {
                                let v = t.prev[c] + (cur[c] - t.prev[c]) * t.pos as f32;
                                t.out.push((v.clamp(-1.0, 1.0) * 32767.0) as i16);
                            }
                            t.pos += step;
                        }
                        t.pos -= 1.0;
                        t.prev = cur;
                    }
                    let mut q = t.queue.lock().unwrap();
                    q.extend(t.out.iter().copied());
                    // never hold more than two seconds (the mixer is stopped or stuck)
                    let max = RATE as usize * 4;
                    if q.len() > max {
                        let cut = q.len() - max;
                        q.drain(..cut);
                    }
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

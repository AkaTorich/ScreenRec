// One recording: capture thread (screen → YUV on the clock's frame grid; a frame the encoder can't take in
// time is dropped, never queued up), encoder thread (OpenH264 tuned for screen content), audio thread
// (mixer → FDK AAC) and a supervisor that completes the file and reports. Events to the window:
// rec-stats (four times a second), rec-done (file written or error).
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::mpsc::{sync_channel, TrySendError};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use openh264::encoder::{BitRate, Complexity, Encoder, EncoderConfig, FrameRate, FrameType, IntraFramePeriod, RateControlMode, UsageType, VuiConfig};
use openh264::formats::YUVSlices;
use openh264::{OpenH264API, Timestamp};
use serde::{Deserialize, Serialize};
use tauri::{AppHandle, Emitter};
use videosqueeze::codec::audio::AacEncoder;
use videosqueeze::codec::Frame;
use videosqueeze::media::h264::{self, AvcConfig};
use videosqueeze::mux::{AudioConfig, AudioOut, OutPacket, VideoConfig, VideoOut};

use crate::audio::{self, Level, Pick, Source};
use crate::capture::{self, Grabber};
use crate::sink::{Clock, Container, Sink};
use crate::yuv;

#[derive(Deserialize, Clone, Debug)]
#[serde(rename_all = "camelCase")]
pub struct Settings {
    pub monitor: usize,
    pub fps: u32,
    /// Output lines, 0 — as the screen.
    pub height: u32,
    /// high / medium / low
    pub quality: String,
    pub system_audio: bool,
    pub mic: bool,
    /// device ids, see `audio::Pick::parse`; empty — the default
    #[serde(default)]
    pub sys_device: String,
    #[serde(default)]
    pub mic_device: String,
    pub cursor: bool,
    /// mp4 / mkv
    pub format: String,
    pub out_dir: String,
}

#[derive(Serialize, Clone)]
pub struct Started {
    pub path: String,
    pub width: usize,
    pub height: usize,
    pub fps: u32,
    pub bitrate: u64,
    pub notes: Vec<String>,
}

#[derive(Serialize, Clone, Default)]
pub struct StatsView {
    pub time: f64,
    pub frames: u64,
    pub dropped: u64,
    pub bytes: u64,
    /// encoder time per frame / frame period (1 — at the limit)
    pub load: f64,
    pub sys: f64,
    pub mic: f64,
    pub paused: bool,
}

#[derive(Serialize, Clone)]
pub struct Done {
    pub path: String,
    pub bytes: u64,
    pub duration: f64,
    pub frames: u64,
    pub dropped: u64,
    pub error: Option<String>,
    pub notes: Vec<String>,
}

#[derive(Default)]
struct Stats {
    frames: AtomicU64,
    dropped: AtomicU64,
    /// encoder microseconds per frame, smoothed
    enc_us: AtomicU64,
    sys: Arc<Level>,
    mic: Arc<Level>,
}

struct Session {
    clock: Arc<Clock>,
    stop: Arc<AtomicBool>,
}

#[derive(Default)]
pub struct Recorder {
    cur: Mutex<Option<Session>>,
}

impl Recorder {
    pub fn busy(&self) -> bool {
        self.cur.lock().unwrap().is_some()
    }

    pub fn pause(&self, on: bool) {
        if let Some(s) = self.cur.lock().unwrap().as_ref() {
            s.clock.set_paused(on);
        }
    }

    pub fn stop(&self) {
        if let Some(s) = self.cur.lock().unwrap().as_ref() {
            s.clock.set_paused(false);
            s.stop.store(true, Ordering::SeqCst);
        }
    }
}

fn bitrate(w: usize, h: usize, fps: u32, quality: &str) -> u64 {
    // bits per pixel per frame; above 30 fps a frame costs less (neighbours are alike)
    let bpp = match quality {
        "high" => 0.11,
        "low" => 0.035,
        _ => 0.06,
    };
    let f = fps as f64;
    let frames = f.min(30.0) + (f - 30.0).max(0.0) * 0.5;
    ((w * h) as f64 * bpp * frames).clamp(300_000.0, 60_000_000.0) as u64
}

struct VideoEncoder {
    enc: Encoder,
    config: Option<AvcConfig>,
}

impl VideoEncoder {
    fn new(bitrate: u64, fps: u32, h: usize) -> Result<Self, String> {
        let config = EncoderConfig::new()
            .bitrate(BitRate::from_bps(bitrate as u32))
            .max_frame_rate(FrameRate::from_hz(fps as f32))
            .rate_control_mode(RateControlMode::Bitrate)
            .skip_frames(false)
            // the screen-content mode is 2.5× slower here (37 ms per 1080p frame against 14.5, examples/bench.rs)
            .usage_type(UsageType::CameraVideoRealTime)
            .complexity(Complexity::Low)
            .intra_frame_period(IntraFramePeriod::from_num_frames(fps * 4))
            .vui(if h >= 720 { VuiConfig::bt709() } else { VuiConfig::bt601() });
        let enc = Encoder::with_api_config(OpenH264API::from_source(), config).map_err(|e| format!("H.264 encoder: {e}"))?;
        Ok(VideoEncoder { enc, config: None })
    }

    /// One frame → length-prefixed NAL units without SPS/PPS (they go into the avcC) and the key flag.
    fn encode(&mut self, f: &Frame) -> Result<Option<(Vec<u8>, bool)>, String> {
        let src = YUVSlices::new((&f.y, &f.u, &f.v), (f.w, f.h), (f.w, f.cw(), f.cw()));
        let bs = self.enc.encode_at(&src, Timestamp::from_millis((f.pts * 1000.0) as u64)).map_err(|e| format!("H.264 encode error: {e}"))?;
        if matches!(bs.frame_type(), FrameType::Skip | FrameType::Invalid) {
            return Ok(None);
        }
        let annexb = bs.to_vec();
        let nals = h264::split_annexb(&annexb);
        if self.config.is_none() {
            self.config = AvcConfig::from_nals(nals.iter().copied());
        }
        let key = nals.iter().any(|n| h264::nal_type(n) == h264::NAL_IDR);
        let body: Vec<&[u8]> = nals.into_iter().filter(|n| !matches!(h264::nal_type(n), h264::NAL_SPS | h264::NAL_PPS | h264::NAL_AUD)).collect();
        if body.is_empty() {
            return Ok(None);
        }
        Ok(Some((h264::join_prefixed(body), key)))
    }
}

/// timeBeginPeriod(1) while alive.
struct TimerResolution;

impl TimerResolution {
    fn fine() -> Self {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Media::timeBeginPeriod(1);
        }
        TimerResolution
    }
}

impl Drop for TimerResolution {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Media::timeEndPeriod(1);
        }
    }
}

fn local_stamp() -> String {
    #[cfg(windows)]
    unsafe {
        use windows_sys::Win32::System::SystemInformation::GetLocalTime;
        let mut t = std::mem::zeroed();
        GetLocalTime(&mut t);
        let t: windows_sys::Win32::Foundation::SYSTEMTIME = t;
        return format!("{:04}-{:02}-{:02} {:02}-{:02}-{:02}", t.wYear, t.wMonth, t.wDay, t.wHour, t.wMinute, t.wSecond);
    }
    #[allow(unreachable_code)]
    {
        let s = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
        format!("{s}")
    }
}

fn out_path(dir: &Path, ext: &str) -> PathBuf {
    let base = format!("ScreenRec {}", local_stamp());
    let mut p = dir.join(format!("{base}.{ext}"));
    let mut n = 2;
    while p.exists() {
        p = dir.join(format!("{base} ({n}).{ext}"));
        n += 1;
    }
    p
}

pub fn default_dir() -> PathBuf {
    let home = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME")).map(PathBuf::from).unwrap_or_else(|| PathBuf::from("."));
    home.join("Videos").join("ScreenRec")
}

pub fn start(app: &AppHandle, rec: &Recorder, s: Settings) -> Result<Started, String> {
    let mut cur = rec.cur.lock().unwrap();
    if cur.is_some() {
        return Err("already recording".into());
    }
    let monitors = capture::monitors();
    let m = monitors.get(s.monitor).or_else(|| monitors.first()).cloned().ok_or("no screen found")?;
    let fps = s.fps.clamp(5, 60);
    let (w, h) = capture::out_size(m.w, m.h, s.height);
    let vbitrate = bitrate(w, h, fps, &s.quality);

    let dir = if s.out_dir.trim().is_empty() { default_dir() } else { PathBuf::from(s.out_dir.trim()) };
    std::fs::create_dir_all(&dir).map_err(|e| format!("cannot create folder {}: {e}", dir.display()))?;
    let container = if s.format == "mkv" { Container::Mkv } else { Container::Mp4 };
    let path = out_path(&dir, if container == Container::Mkv { "mkv" } else { "mp4" });

    let want_audio = s.system_audio || s.mic;
    let clock = Arc::new(Clock::new());
    let stop = Arc::new(AtomicBool::new(false));
    let stats = Arc::new(Stats::default());
    let sink = Arc::new(Mutex::new(Some(Sink::new(path.clone(), container, want_audio))));
    let error: Arc<Mutex<Option<String>>> = Arc::new(Mutex::new(None));
    let notes: Arc<Mutex<Vec<String>>> = Arc::new(Mutex::new(Vec::new()));
    let fail = {
        let error = error.clone();
        let stop = stop.clone();
        move |e: String| {
            let mut g = error.lock().unwrap_or_else(|e| e.into_inner());
            if g.is_none() {
                *g = Some(e);
            }
            stop.store(true, Ordering::SeqCst);
        }
    };

    // capture → encoder: two frames at most in flight
    let (tx, rx) = sync_channel::<Frame>(2);
    let (ready_tx, ready_rx) = std::sync::mpsc::channel::<Result<(), String>>();

    let capture = {
        let (clock, stop, stats, fail) = (clock.clone(), stop.clone(), stats.clone(), fail.clone());
        let src = (m.x, m.y, m.w, m.h);
        let cursor = s.cursor;
        thread::Builder::new().name("capture".into()).spawn(move || {
            let mut g = match Grabber::new(src, w, h, cursor) {
                Ok(g) => {
                    let _ = ready_tx.send(Ok(()));
                    g
                }
                Err(e) => {
                    let _ = ready_tx.send(Err(e));
                    return;
                }
            };
            let period = 1.0 / fps as f64;
            let mut next = 0.0f64;
            // 1 ms sleep resolution for the frame grid (the default 15.6 ms loses frames)
            let _timer = TimerResolution::fine();
            while !stop.load(Ordering::SeqCst) {
                if clock.paused() {
                    thread::sleep(Duration::from_millis(15));
                    continue;
                }
                let now = clock.now();
                if now < next {
                    thread::sleep(Duration::from_secs_f64((next - now).min(0.02)));
                    continue;
                }
                let px = g.grab();
                let frame = yuv::bgra_to_frame(px, w, h, now);
                match tx.try_send(frame) {
                    Ok(()) => {}
                    Err(TrySendError::Full(_)) => {
                        stats.dropped.fetch_add(1, Ordering::Relaxed);
                    }
                    Err(TrySendError::Disconnected(_)) => break,
                }
                // keep to the grid; when a whole frame behind, start the grid anew from now
                next += period;
                let now = clock.now();
                if now > next + period {
                    next = now;
                }
            }
            drop(tx);
            let _ = &fail;
        }).map_err(|e| e.to_string())?
    };
    match ready_rx.recv() {
        Ok(Ok(())) => {}
        Ok(Err(e)) => {
            stop.store(true, Ordering::SeqCst);
            let _ = capture.join();
            return Err(e);
        }
        Err(_) => return Err("capture did not start".into()),
    }

    let encoder = {
        let (sink, stats, fail) = (sink.clone(), stats.clone(), fail.clone());
        thread::Builder::new().name("encoder".into()).spawn(move || {
            let mut enc = match VideoEncoder::new(vbitrate, fps, h) {
                Ok(e) => e,
                Err(e) => return fail(e),
            };
            let mut set = false;
            for f in rx {
                let t0 = Instant::now();
                match enc.encode(&f) {
                    Ok(Some((data, key))) => {
                        let mut g = lock(&sink);
                        let Some(sk) = g.as_mut() else { break };
                        if !set {
                            if let Some(cfg) = enc.config.clone() {
                                sk.set_video(VideoOut { config: VideoConfig::Avc(cfg), width: w as u32, height: h as u32, fps: fps as f64, matrix: None, fourcc: *b"H264" });
                                set = true;
                            }
                        }
                        if let Err(e) = sk.video(OutPacket { pts: f.pts, dts: Some(f.pts), dur: 1.0 / fps as f64, key, data }) {
                            drop(g);
                            return fail(e);
                        }
                        stats.frames.fetch_add(1, Ordering::Relaxed);
                    }
                    Ok(None) => {}
                    Err(e) => return fail(e),
                }
                let us = t0.elapsed().as_micros() as u64;
                let old = stats.enc_us.load(Ordering::Relaxed);
                stats.enc_us.store(if old == 0 { us } else { (old * 7 + us) / 8 }, Ordering::Relaxed);
            }
            if let Some(sk) = lock(&sink).as_mut() {
                sk.end_video();
            }
        }).map_err(|e| e.to_string())?
    };

    let audio_thread = if want_audio {
        let (clock, stop, stats, sink, fail, notes) = (clock.clone(), stop.clone(), stats.clone(), sink.clone(), fail.clone(), notes.clone());
        let mut picks: Vec<(Pick, Arc<Level>, &'static str)> = Vec::new();
        if s.system_audio {
            picks.push((Pick::parse(&s.sys_device, true), stats.sys.clone(), "SYSTEM SOUND OFF"));
        }
        if s.mic {
            picks.push((Pick::parse(&s.mic_device, false), stats.mic.clone(), "MICROPHONE OFF"));
        }
        Some(thread::Builder::new().name("audio".into()).spawn(move || {
            let mut sources: Vec<Source> = Vec::new();
            let opened = audio::open_all(&picks.iter().map(|(p, l, _)| (p.clone(), l.clone())).collect::<Vec<_>>());
            for (res, (_, _, off)) in opened.into_iter().zip(&picks) {
                match res {
                    Ok(src) => sources.push(src),
                    Err(e) => notes.lock().unwrap().push(format!("{off}: {e}")),
                }
            }
            let mut aac = match (!sources.is_empty()).then(|| AacEncoder::new(audio::RATE, 2, 160_000)) {
                Some(Ok(a)) => a,
                other => {
                    if let Some(Err(e)) = other {
                        notes.lock().unwrap().push(format!("NO SOUND: {e}"));
                    }
                    if let Some(sk) = lock(&sink).as_mut() {
                        sk.drop_audio();
                    }
                    return;
                }
            };
            let keeps_priming = {
                let mut g = lock(&sink);
                let Some(sk) = g.as_mut() else { return };
                sk.set_audio(AudioOut { config: AudioConfig::Aac(aac.asc()), rate: aac.rate, channels: aac.channels, bitrate: 160_000 });
                sk.keeps_priming()
            };
            let send = |aac: &AacEncoder, units: Vec<Vec<u8>>| -> Result<(), String> {
                let first = aac.frames_out - units.len() as u64;
                let mut g = lock(&sink);
                let Some(sk) = g.as_mut() else { return Ok(()) };
                for (k, data) in units.into_iter().enumerate() {
                    let pts = aac.unit_pts(0.0, first + k as u64);
                    if pts < -1e-6 && !keeps_priming {
                        continue;
                    }
                    sk.audio(OutPacket { pts, dts: None, dur: aac.frame_dur(), key: true, data })?;
                }
                Ok(())
            };
            let mut produced: u64 = 0;
            loop {
                let stopping = stop.load(Ordering::SeqCst);
                if clock.paused() {
                    for s in sources.iter_mut() {
                        s.clear();
                    }
                    thread::sleep(Duration::from_millis(10));
                    continue;
                }
                let lag = if stopping { 0.0 } else { audio::LATENCY };
                let target = ((clock.now() - lag).max(0.0) * audio::RATE as f64) as u64;
                if target > produced && (target - produced >= 480 || stopping) {
                    let n = (target - produced) as usize;
                    let pcm = audio::mix(&mut sources, n);
                    produced = target;
                    match aac.push(&pcm, 2) {
                        Ok(units) => {
                            if let Err(e) = send(&aac, units) {
                                return fail(e);
                            }
                        }
                        Err(e) => return fail(e),
                    }
                }
                if stopping {
                    break;
                }
                thread::sleep(Duration::from_millis(10));
            }
            match aac.finish() {
                Ok(units) => {
                    if let Err(e) = send(&aac, units) {
                        return fail(e);
                    }
                }
                Err(e) => return fail(e),
            }
            if let Some(sk) = lock(&sink).as_mut() {
                sk.end_audio();
            }
        }).map_err(|e| e.to_string())?)
    } else {
        None
    };

    // stats for the window
    {
        let (app, clock, stop, stats, sink) = (app.clone(), clock.clone(), stop.clone(), stats.clone(), sink.clone());
        thread::spawn(move || {
            while !stop.load(Ordering::SeqCst) {
                let bytes = lock(&sink).as_ref().map(|s| s.bytes).unwrap_or(0);
                let view = StatsView {
                    time: clock.now(),
                    frames: stats.frames.load(Ordering::Relaxed),
                    dropped: stats.dropped.load(Ordering::Relaxed),
                    bytes,
                    load: stats.enc_us.load(Ordering::Relaxed) as f64 / 1e6 * fps as f64,
                    sys: stats.sys.get(),
                    mic: stats.mic.get(),
                    paused: clock.paused(),
                };
                let _ = app.emit("rec-stats", view);
                thread::sleep(Duration::from_millis(250));
            }
        });
    }

    // supervisor: waits for everything, completes the file, reports
    {
        let (app, clock, stats, sink, error, notes, path) = (app.clone(), clock.clone(), stats.clone(), sink.clone(), error.clone(), notes.clone(), path.clone());
        thread::Builder::new().name("supervisor".into()).spawn(move || {
            let joined = [Some(capture.join()), Some(encoder.join()), audio_thread.map(|a| a.join())];
            if joined.iter().flatten().any(|r| r.is_err()) {
                let mut g = error.lock().unwrap_or_else(|e| e.into_inner());
                if g.is_none() {
                    *g = Some("internal error (see ScreenRec.log in the temp folder)".into());
                }
            }
            let duration = clock.now();
            let mut err = error.lock().unwrap_or_else(|e| e.into_inner()).clone();
            let sk = lock(&sink).take();
            let mut bytes = 0;
            if let Some(sk) = sk {
                match sk.finish() {
                    Ok(true) => bytes = std::fs::metadata(&path).map(|m| m.len()).unwrap_or(0),
                    Ok(false) => {
                        if err.is_none() {
                            err = Some("nothing was recorded".into());
                        }
                    }
                    Err(e) => err = Some(err.unwrap_or(e)),
                }
            }
            let done = Done {
                path: path.to_string_lossy().into_owned(),
                bytes,
                duration,
                frames: stats.frames.load(Ordering::Relaxed),
                dropped: stats.dropped.load(Ordering::Relaxed),
                error: err,
                notes: notes.lock().unwrap().clone(),
            };
            let rec = app_state(&app);
            *rec.cur.lock().unwrap() = None;
            let _ = app.emit("rec-done", done);
        }).map_err(|e| e.to_string())?;
    }

    *cur = Some(Session { clock, stop });
    drop(cur);
    // sound devices open within a moment; their notes go with the start answer
    if want_audio {
        thread::sleep(Duration::from_millis(150));
    }
    let notes = notes.lock().unwrap().clone();
    Ok(Started { path: path.to_string_lossy().into_owned(), width: w, height: h, fps, bitrate: vbitrate, notes })
}

/// A thread that failed while holding the file must not take the others down with it.
fn lock<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|e| e.into_inner())
}

fn app_state(app: &AppHandle) -> tauri::State<'_, Recorder> {
    use tauri::Manager;
    app.state::<Recorder>()
}

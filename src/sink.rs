// Recording clock and the output file. The clock runs from the start and stands still while paused: video
// frames and audio samples both take their time from it, so they stay together. The sink holds packets
// until both track setups are known (the H.264 headers come with the first encoded frame), then writes
// them interleaved in time order through VideoSqueeze's MP4 or MKV writer.
use std::collections::VecDeque;
use std::path::PathBuf;
use std::sync::Mutex;
use std::time::Instant;

use videosqueeze::mux::mkv_out::MkvMuxer;
use videosqueeze::mux::mp4_out::{Brand, Mp4Muxer};
use videosqueeze::mux::{AudioOut, Muxer, OutPacket, VideoOut};

pub struct Clock {
    start: Instant,
    state: Mutex<(f64, Option<Instant>)>,
}

impl Clock {
    pub fn new() -> Self {
        Clock { start: Instant::now(), state: Mutex::new((0.0, None)) }
    }

    /// Recording time in seconds, pauses left out.
    pub fn now(&self) -> f64 {
        let s = self.state.lock().unwrap();
        let end = s.1.unwrap_or_else(Instant::now);
        (end - self.start).as_secs_f64() - s.0
    }

    pub fn paused(&self) -> bool {
        self.state.lock().unwrap().1.is_some()
    }

    pub fn set_paused(&self, on: bool) {
        let mut s = self.state.lock().unwrap();
        match (on, s.1) {
            (true, None) => s.1 = Some(Instant::now()),
            (false, Some(t)) => {
                s.0 += t.elapsed().as_secs_f64();
                s.1 = None;
            }
            _ => {}
        }
    }
}

/// The writers themselves (concrete types: they go between threads).
enum Out {
    Mp4(Mp4Muxer),
    Mkv(MkvMuxer),
}

impl Out {
    fn muxer(&mut self) -> &mut dyn Muxer {
        match self {
            Out::Mp4(m) => m,
            Out::Mkv(m) => m,
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
pub enum Container {
    Mp4,
    Mkv,
}

pub struct Sink {
    path: PathBuf,
    container: Container,
    video: Option<VideoOut>,
    audio: Option<AudioOut>,
    want_audio: bool,
    muxer: Option<Out>,
    vq: VecDeque<OutPacket>,
    aq: VecDeque<OutPacket>,
    video_end: bool,
    audio_end: bool,
    pub bytes: u64,
}

impl Sink {
    pub fn new(path: PathBuf, container: Container, want_audio: bool) -> Self {
        Sink {
            path,
            container,
            video: None,
            audio: None,
            want_audio,
            muxer: None,
            vq: VecDeque::new(),
            aq: VecDeque::new(),
            video_end: false,
            audio_end: !want_audio,
            bytes: 0,
        }
    }

    pub fn keeps_priming(&self) -> bool {
        self.container == Container::Mp4
    }

    pub fn set_video(&mut self, v: VideoOut) {
        self.video = Some(v);
    }

    pub fn set_audio(&mut self, a: AudioOut) {
        self.audio = Some(a);
    }

    /// Audio could not start: the file goes on without it.
    pub fn drop_audio(&mut self) {
        self.want_audio = false;
        self.audio = None;
        self.aq.clear();
        self.audio_end = true;
    }

    pub fn video(&mut self, p: OutPacket) -> Result<(), String> {
        self.vq.push_back(p);
        self.pump(false)
    }

    pub fn audio(&mut self, p: OutPacket) -> Result<(), String> {
        if self.want_audio {
            self.aq.push_back(p);
        }
        self.pump(false)
    }

    pub fn end_video(&mut self) {
        self.video_end = true;
    }

    pub fn end_audio(&mut self) {
        self.audio_end = true;
    }

    fn open(&mut self) -> Result<bool, String> {
        if self.muxer.is_some() {
            return Ok(true);
        }
        let Some(v) = self.video.clone() else { return Ok(false) };
        if self.want_audio && self.audio.is_none() {
            return Ok(false);
        }
        let a = if self.want_audio { self.audio.clone() } else { None };
        let m = match self.container {
            Container::Mp4 => Out::Mp4(Mp4Muxer::create(&self.path, Brand::Mp4, Some(v), a)?),
            Container::Mkv => Out::Mkv(MkvMuxer::create(&self.path, Some(v), a)?),
        };
        self.muxer = Some(m);
        Ok(true)
    }

    /// Writes what can go out in time order; `all` — at the end, everything left.
    fn pump(&mut self, all: bool) -> Result<(), String> {
        if !self.open()? {
            // nothing known yet — keep a bounded backlog of audio
            while self.aq.len() > 4000 {
                self.aq.pop_front();
            }
            return Ok(());
        }
        let m = self.muxer.as_mut().unwrap().muxer();
        loop {
            // the earlier packet goes first; a lone queue goes only when the other track has ended
            let (take_video, take_audio) = match (self.vq.front(), self.aq.front()) {
                (Some(v), Some(a)) => (v.pts <= a.pts, v.pts > a.pts),
                (Some(_), None) => (all || self.audio_end, false),
                (None, Some(_)) => (false, all || self.video_end),
                (None, None) => break,
            };
            if take_video {
                let p = self.vq.pop_front().unwrap();
                self.bytes += p.data.len() as u64;
                m.write_video(&p)?;
            } else if take_audio {
                let p = self.aq.pop_front().unwrap();
                self.bytes += p.data.len() as u64;
                m.write_audio(&p)?;
            } else {
                break;
            }
        }
        Ok(())
    }

    /// Completes the file. Returns false when nothing was recorded.
    pub fn finish(mut self) -> Result<bool, String> {
        self.video_end = true;
        self.audio_end = true;
        if !self.open()? {
            return Ok(false);
        }
        self.pump(true)?;
        match self.muxer.take().unwrap() {
            Out::Mp4(m) => Box::new(m).finish(&|_| {})?,
            Out::Mkv(m) => Box::new(m).finish(&|_| {})?,
        }
        Ok(true)
    }
}

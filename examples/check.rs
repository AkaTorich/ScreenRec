// Reads a recording back with VideoSqueeze's readers and decoders: tracks, every video frame decoded
// (count, time span, gaps), audio decoded (length, loudness), one frame from the middle saved as JPEG.
// cargo run --release --example check -- <file> [frame.jpg]
use std::path::Path;

use videosqueeze::codec::audio::AudioDecoder;
use videosqueeze::codec::color::frame_to_rgba;
use videosqueeze::codec::video::VideoDecoder;
use videosqueeze::media::{self, Kind};

fn main() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let path = Path::new(args.get(1).ok_or("usage: check <file> [frame.jpg]")?);
    let mut demux = media::open(path)?;
    let info = demux.info().clone();
    println!("container {} · duration {:.3} s · size {} bytes", info.container, info.duration, info.size);
    if let Some(v) = &info.video {
        println!("video {} {}x{} {:.2} fps", v.name, v.width, v.height, v.fps);
    }
    if let Some(a) = &info.audio {
        println!("audio {} {} Hz {} ch", a.name, a.sample_rate, a.channels);
    }
    let mut vdec = info.video.as_ref().map(VideoDecoder::new).transpose()?;
    let mut adec = info.audio.as_ref().map(AudioDecoder::new).transpose()?;
    let mut times: Vec<f64> = Vec::new();
    let mut keys = 0;
    let mut samples = 0usize;
    let mut sq = 0f64;
    let mut peak = 0i32;
    let mut mid = None;
    // loudness per 100 ms, to see gaps
    let mut env: Vec<i32> = Vec::new();
    let target = info.duration / 2.0;
    while let Some(p) = demux.next()? {
        match p.kind {
            Kind::Video => {
                if p.key {
                    keys += 1;
                }
                for f in vdec.as_mut().unwrap().feed(&p)? {
                    if mid.is_none() && f.pts >= target {
                        mid = Some(f.clone());
                    }
                    times.push(f.pts);
                }
            }
            Kind::Audio => {
                let a = adec.as_mut().unwrap();
                let pcm = a.decode(&p.data);
                let ch = a.channels.max(1) as usize;
                let per = a.rate as usize / 10;
                for (k, s) in pcm.iter().enumerate() {
                    sq += (*s as f64).powi(2);
                    peak = peak.max((*s as i32).abs());
                    let slot = (samples + k / ch) / per;
                    if env.len() <= slot {
                        env.resize(slot + 1, 0);
                    }
                    env[slot] = env[slot].max((*s as i32).abs());
                }
                samples += pcm.len() / ch;
            }
        }
    }
    if let Some(d) = vdec.as_mut() {
        times.extend(d.finish()?.iter().map(|f| f.pts));
    }
    if !times.is_empty() {
        let gaps: Vec<f64> = times.windows(2).map(|w| w[1] - w[0]).collect();
        let max_gap = gaps.iter().cloned().fold(0.0, f64::max);
        let avg = (times[times.len() - 1] - times[0]) / gaps.len().max(1) as f64;
        println!(
            "video frames decoded {} · keyframes {} · {:.3} … {:.3} s · avg step {:.1} ms · max gap {:.1} ms",
            times.len(),
            keys,
            times[0],
            times[times.len() - 1],
            avg * 1000.0,
            max_gap * 1000.0
        );
    }
    if let (Some(a), true) = (adec.as_ref(), samples > 0) {
        let rms = (sq / (samples * a.channels as usize) as f64).sqrt();
        println!("audio {:.3} s decoded · rms {:.0} · peak {}", samples as f64 / a.rate as f64, rms, peak);
        let line: String = env.iter().map(|&v| if v > peak / 2 { '#' } else if v > peak / 20 { '+' } else if v > 30 { '.' } else { '_' }).collect();
        println!("peaks per 100 ms: {line}");
    }
    if let (Some(out), Some(f)) = (args.get(2), mid) {
        let rgba = frame_to_rgba(&f);
        let rgb: Vec<u8> = rgba.chunks_exact(4).flat_map(|p| [p[0], p[1], p[2]]).collect();
        let mut buf = Vec::new();
        jpeg_encoder::Encoder::new(&mut buf, 85).encode(&rgb, f.w as u16, f.h as u16, jpeg_encoder::ColorType::Rgb).map_err(|e| e.to_string())?;
        std::fs::write(out, buf).map_err(|e| e.to_string())?;
        println!("frame at {:.2} s → {out}", f.pts);
    }
    Ok(())
}

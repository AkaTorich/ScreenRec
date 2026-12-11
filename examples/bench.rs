// Timing of one frame's way on this machine: screen grab, BGRA → YUV, H.264 encode (primary screen).
// cargo run --release --example bench
#[path = "../src/capture.rs"]
mod capture;
#[path = "../src/yuv.rs"]
mod yuv;

use std::time::Instant;

use openh264::encoder::{BitRate, Complexity, Encoder, EncoderConfig, FrameRate, RateControlMode, UsageType};
use openh264::formats::YUVSlices;
use openh264::OpenH264API;

fn main() {
    let m = capture::monitors().into_iter().next().expect("no screen");
    let (w, h) = capture::out_size(m.w, m.h, 0);
    println!("screen {}x{} → {}x{}", m.w, m.h, w, h);
    let mut g = capture::Grabber::new((m.x, m.y, m.w, m.h), w, h, true).unwrap();
    let n = 60;
    let (mut tg, mut tc) = (0.0, 0.0);
    let mut frames = Vec::new();
    for i in 0..n {
        let t = Instant::now();
        let px = g.grab().to_vec();
        tg += t.elapsed().as_secs_f64();
        let t = Instant::now();
        frames.push(yuv::bgra_to_frame(&px, w, h, i as f64 / 30.0));
        tc += t.elapsed().as_secs_f64();
    }
    println!("grab {:.1} ms · convert {:.1} ms", tg / n as f64 * 1e3, tc / n as f64 * 1e3);
    for (name, cx, usage) in [
        ("low/screen", Complexity::Low, UsageType::ScreenContentRealTime),
        ("medium/screen", Complexity::Medium, UsageType::ScreenContentRealTime),
        ("low/camera", Complexity::Low, UsageType::CameraVideoRealTime),
    ] {
        for threads in [1u16, 4] {
            let cfg = EncoderConfig::new()
                .bitrate(BitRate::from_bps(4_000_000))
                .max_frame_rate(FrameRate::from_hz(30.0))
                .rate_control_mode(RateControlMode::Bitrate)
                .skip_frames(false)
                .usage_type(usage)
                .complexity(cx)
                .num_threads(threads);
            let mut enc = Encoder::with_api_config(OpenH264API::from_source(), cfg).unwrap();
            let t = Instant::now();
            let mut bytes = 0;
            for f in &frames {
                let src = YUVSlices::new((&f.y, &f.u, &f.v), (f.w, f.h), (f.w, f.cw(), f.cw()));
                bytes += enc.encode(&src).unwrap().to_vec().len();
            }
            println!("encode {name} threads {threads}: {:.1} ms/frame · {} KB", t.elapsed().as_secs_f64() / n as f64 * 1e3, bytes / 1024);
        }
    }
}

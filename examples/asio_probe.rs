// ASIO input probe: opens a driver's inputs for a few seconds and prints callbacks and the peak of every
// channel. `cargo run --features asio --example asio_probe -- "MiniFuse ASIO Driver" 3`
#[cfg(feature = "asio")]
fn main() {
    use cpal::traits::{DeviceTrait, HostTrait, StreamTrait};
    use std::sync::{Arc, Mutex};
    unsafe {
        windows_sys::Win32::System::Com::CoInitializeEx(std::ptr::null(), windows_sys::Win32::System::Com::COINIT_APARTMENTTHREADED as u32);
    }
    let args: Vec<String> = std::env::args().collect();
    let want = args.get(1).cloned().unwrap_or_else(|| "MiniFuse ASIO Driver".into());
    let secs: u64 = args.get(2).and_then(|s| s.parse().ok()).unwrap_or(3);
    // "play:<output name>" plays a 440 Hz tone into a Windows output instead
    if let Some(n) = want.strip_prefix("play:") {
        let host = cpal::default_host();
        #[allow(deprecated)]
        let dev = host.output_devices().unwrap().find(|d| d.name().ok().as_deref() == Some(n)).expect("output");
        let cfg = dev.default_output_config().unwrap();
        let (ch, rate) = (cfg.channels() as usize, cfg.sample_rate().0 as f32);
        let mut t = 0f32;
        let s = dev
            .build_output_stream(
                &cfg.config(),
                move |d: &mut [f32], _: &_| {
                    for f in d.chunks_exact_mut(ch) {
                        let v = 0.2 * (t * 440.0 * std::f32::consts::TAU / rate).sin();
                        f.iter_mut().for_each(|x| *x = v);
                        t += 1.0;
                    }
                },
                |e| eprintln!("error {e}"),
                None,
            )
            .unwrap();
        s.play().unwrap();
        std::thread::sleep(std::time::Duration::from_secs(secs));
        return;
    }
    // "wasapi:<input name>" probes a Windows input, "out:<output name>" a Windows output loopback
    let (host, name, out) = if let Some(n) = want.strip_prefix("wasapi:") {
        (cpal::default_host(), n.to_string(), false)
    } else if let Some(n) = want.strip_prefix("out:") {
        (cpal::default_host(), n.to_string(), true)
    } else {
        (cpal::host_from_id(cpal::HostId::Asio).expect("asio host"), want.clone(), false)
    };
    #[allow(deprecated)]
    let list = if out { host.output_devices().unwrap().collect::<Vec<_>>() } else { host.input_devices().unwrap().collect() };
    let dev = list.into_iter().find(|d| d.name().ok().as_deref() == Some(name.as_str())).expect("device");
    let cfg = if out { dev.default_output_config() } else { dev.default_input_config() }.expect("config");
    println!("format {:?} · {} ch · {} Hz", cfg.sample_format(), cfg.channels(), cfg.sample_rate().0);
    let n = cfg.channels() as usize;
    let peaks = Arc::new(Mutex::new((0u64, vec![0f32; n])));
    let p = peaks.clone();
    let stream = match cfg.sample_format() {
        cpal::SampleFormat::I32 => dev.build_input_stream(
            &cfg.config(),
            move |d: &[i32], _: &_| {
                let mut g = p.lock().unwrap();
                g.0 += 1;
                for f in d.chunks_exact(n) {
                    for (c, s) in f.iter().enumerate() {
                        g.1[c] = g.1[c].max((*s as f32 / i32::MAX as f32).abs());
                    }
                }
            },
            |e| eprintln!("error {e}"),
            None,
        ),
        _ => dev.build_input_stream(
            &cfg.config(),
            move |d: &[f32], _: &_| {
                let mut g = p.lock().unwrap();
                g.0 += 1;
                for f in d.chunks_exact(n) {
                    for (c, s) in f.iter().enumerate() {
                        g.1[c] = g.1[c].max(s.abs());
                    }
                }
            },
            |e| eprintln!("error {e}"),
            None,
        ),
    }
    .expect("stream");
    stream.play().unwrap();
    std::thread::sleep(std::time::Duration::from_secs(secs));
    drop(stream);
    let g = peaks.lock().unwrap();
    println!("callbacks {}", g.0);
    for (c, v) in g.1.iter().enumerate() {
        println!("ch {} peak {:.6}", c + 1, v);
    }
}

#[cfg(not(feature = "asio"))]
fn main() {
    eprintln!("build with --features asio");
}

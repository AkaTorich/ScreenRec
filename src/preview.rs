// Live preview for the window: a small picture of the chosen screen about four times a second, sent as a
// JPEG data URL (event `preview`). Its own small capture, scaled by GDI, so it costs next to nothing and
// runs the same while recording. Off while the window is hidden or minimized (the page says so).
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use serde::Serialize;
use tauri::{AppHandle, Emitter, Manager};

use crate::capture::{self, Grabber};
use crate::yuv;

const WIDTH: usize = 480;

#[derive(Default)]
pub struct Preview {
    want: Mutex<Option<usize>>,
}

#[derive(Serialize, Clone)]
struct Shot {
    monitor: usize,
    url: String,
}

#[tauri::command]
pub fn set_preview(preview: tauri::State<Preview>, monitor: Option<usize>) {
    *preview.want.lock().unwrap() = monitor;
}

pub fn start(app: AppHandle) {
    thread::spawn(move || {
        let mut grabber: Option<(usize, Grabber)> = None;
        loop {
            let want = *app.state::<Preview>().want.lock().unwrap();
            let Some(index) = want else {
                grabber = None;
                thread::sleep(Duration::from_millis(150));
                continue;
            };
            if grabber.as_ref().map(|g| g.0) != Some(index) {
                grabber = None;
                if let Some(m) = capture::monitors().get(index) {
                    let h = ((WIDTH as f64 * m.h as f64 / m.w.max(1) as f64).round() as usize).max(2);
                    if let Ok(g) = Grabber::new((m.x, m.y, m.w, m.h), WIDTH, h, true) {
                        grabber = Some((index, g));
                    }
                }
            }
            if let Some((i, g)) = grabber.as_mut() {
                let (w, h) = (g.w, g.h);
                let px = g.grab().to_vec();
                if let Some(url) = yuv::jpeg_data_url(&px, w, h) {
                    let _ = app.emit("preview", Shot { monitor: *i, url });
                }
            }
            // slower while recording: the recorder's own capture comes first
            let busy = app.state::<crate::rec::Recorder>().busy();
            thread::sleep(Duration::from_millis(if busy { 500 } else { 240 }));
        }
    });
}

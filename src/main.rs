// ScreenRec: screen recorder — one monitor with the mouse cursor, system sound and microphone, into MP4 or
// MKV (H.264 + AAC). Window — Tauri 2 (ui/), the same skin as VideoSqueeze; codecs and file writers come
// from the VideoSqueeze library. Capture — capture, colour — yuv, sound — audio, file — sink,
// one recording — rec, live picture — preview. Hotkeys F9 (start/stop) and F10 (pause) work anywhere.
#![windows_subsystem = "windows"]

mod audio;
mod boot;
mod capture;
mod preview;
mod rec;
mod shape;
mod sink;
mod yuv;

use std::path::PathBuf;

use serde::Serialize;
use tauri::{AppHandle, Emitter, State};
use tauri_plugin_global_shortcut::{Code, GlobalShortcutExt, Shortcut, ShortcutState};

#[tauri::command]
fn list_monitors() -> Vec<capture::Monitor> {
    capture::monitors()
}

/// Off the window thread: ASIO drivers are loaded one by one to read their channels.
#[tauri::command]
async fn audio_devices() -> audio::Devices {
    std::thread::spawn(audio::devices).join().unwrap_or_default()
}

#[tauri::command]
fn default_dir() -> String {
    rec::default_dir().to_string_lossy().into_owned()
}

#[tauri::command]
fn start_recording(app: AppHandle, recorder: State<rec::Recorder>, settings: rec::Settings) -> Result<rec::Started, String> {
    rec::start(&app, &recorder, settings)
}

#[tauri::command]
fn pause_recording(recorder: State<rec::Recorder>, paused: bool) {
    recorder.pause(paused);
}

#[tauri::command]
fn stop_recording(recorder: State<rec::Recorder>) {
    recorder.stop();
}

#[tauri::command]
fn is_recording(recorder: State<rec::Recorder>) -> bool {
    recorder.busy()
}

#[derive(Serialize)]
struct Recording {
    path: String,
    name: String,
    bytes: u64,
    modified: u64,
    duration: f64,
    width: u32,
    height: u32,
}

/// Recordings in a folder (MP4 and MKV), newest first, with length and size read from the files.
#[tauri::command]
async fn list_recordings(dir: String) -> Vec<Recording> {
    let dir = if dir.trim().is_empty() { rec::default_dir() } else { PathBuf::from(dir.trim()) };
    let Ok(rd) = std::fs::read_dir(&dir) else { return Vec::new() };
    let mut files: Vec<(PathBuf, u64, u64)> = rd
        .flatten()
        .filter_map(|e| {
            let p = e.path();
            let ext = p.extension()?.to_string_lossy().to_lowercase();
            if ext != "mp4" && ext != "mkv" {
                return None;
            }
            let md = e.metadata().ok()?;
            let modified = md.modified().ok()?.duration_since(std::time::UNIX_EPOCH).ok()?.as_secs();
            Some((p, md.len(), modified))
        })
        .collect();
    files.sort_by(|a, b| b.2.cmp(&a.2));
    files.truncate(60);
    files
        .into_iter()
        .map(|(p, bytes, modified)| {
            let info = videosqueeze::media::probe(&p).ok();
            let v = info.as_ref().and_then(|i| i.video.as_ref());
            Recording {
                name: p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default(),
                path: p.to_string_lossy().into_owned(),
                bytes,
                modified,
                duration: info.as_ref().map(|i| i.duration).unwrap_or(0.0),
                width: v.map(|v| v.width).unwrap_or(0),
                height: v.map(|v| v.height).unwrap_or(0),
            }
        })
        .collect()
}

/// Explorer with the file selected.
#[tauri::command]
fn reveal_path(path: String) {
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        let _ = std::process::Command::new("explorer").raw_arg(format!("/select,\"{path}\"")).spawn();
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// The file or folder in its default program.
#[tauri::command]
fn open_path(path: String) {
    #[cfg(windows)]
    {
        let _ = std::process::Command::new("explorer").arg(&path).spawn();
    }
    #[cfg(not(windows))]
    let _ = path;
}

/// Panics of any thread go to %TEMP%\ScreenRec.log (the program has no console).
fn log_panics() {
    let default = std::panic::take_hook();
    std::panic::set_hook(Box::new(move |info| {
        let path = std::env::temp_dir().join("ScreenRec.log");
        if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
            use std::io::Write;
            let name = std::thread::current().name().unwrap_or("?").to_string();
            let _ = writeln!(f, "panic in thread {name}: {info}");
        }
        default(info);
    }));
}

fn main() {
    log_panics();
    tauri::Builder::default()
        .plugin(tauri_plugin_dialog::init())
        .plugin(
            tauri_plugin_global_shortcut::Builder::new()
                .with_handler(|app, shortcut, event| {
                    if event.state() != ShortcutState::Pressed {
                        return;
                    }
                    let what = match shortcut.key {
                        Code::F9 => "toggle",
                        Code::F10 => "pause",
                        _ => return,
                    };
                    let _ = app.emit("hotkey", what);
                })
                .build(),
        )
        .manage(rec::Recorder::default())
        .manage(preview::Preview::default())
        .manage(boot::Boot::default())
        .manage(shape::Shape::default())
        .setup(|app| {
            // a key another program holds just stays unbound
            let _ = app.global_shortcut().register(Shortcut::new(None, Code::F9));
            let _ = app.global_shortcut().register(Shortcut::new(None, Code::F10));
            preview::start(app.handle().clone());
            boot::start(app.handle());
            Ok(())
        })
        .invoke_handler(tauri::generate_handler![
            boot::boot_step,
            boot::boot_status,
            boot::app_ready,
            shape::set_window_shape,
            preview::set_preview,
            list_monitors,
            audio_devices,
            default_dir,
            start_recording,
            pause_recording,
            stop_recording,
            is_recording,
            list_recordings,
            reveal_path,
            open_path,
        ])
        .run(tauri::generate_context!())
        .expect("ScreenRec failed to start");
}

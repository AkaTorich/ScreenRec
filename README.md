# ScreenRec — screen recorder

A Rust + Tauri 2 screen recorder in the VideoSqueeze skin (same window shape, neon edge, own font,
dispersion effects, splash screen). It records one monitor with the mouse cursor, system sound and the
microphone into **MP4** or **MKV** (H.264 + AAC). The codecs and file writers are VideoSqueeze's own
library (`../VideoSqueeze`, path dependency): OpenH264, FDK AAC, the MP4 and MKV muxers.

## Use
- **REC / PAUSE / STOP** buttons, or anywhere in Windows: **F9** start/stop, **F10** pause/resume.
- Settings: frame rate (15–60), quality (bitrate per pixel), resolution (original … 480p, only down),
  format (MP4, or MKV that survives a crash), system sound, microphone, cursor, countdown, minimize on REC,
  folder (default `Videos\ScreenRec`).
- Live screen picture, time, file size, real frame rate and dropped frames, sound meters, encoder load in
  the status bar. The list of recordings (length and size read from the files): double-click plays,
  SHOW IN FOLDER.

## How it works — `src/`
- `capture.rs` — monitors (EnumDisplayMonitors) and `Grabber`: GDI BitBlt/StretchBlt into a DIB, cursor
  drawn with DrawIconEx.
- `yuv.rs` — BGRA → YUV 4:2:0 in integers, rows in parallel (BT.709 from 720 lines); JPEG preview.
- `audio.rs` — WASAPI through cpal: loopback of the default output and the default microphone, each
  resampled to 48 kHz stereo into a queue; the mixer takes as much as the clock advanced, silence when a
  source sends nothing, drift trimmed.
- `sink.rs` — recording clock (stops on pause) and the output file: packets held until both track setups
  are known, then written interleaved in time order.
- `rec.rs` — one recording: capture thread on the frame grid (1 ms timer; a frame the encoder can't take
  is dropped), encoder thread (OpenH264, camera real-time mode — 2.5× faster than its screen mode here),
  audio thread (FDK AAC 160 kbit/s), supervisor that completes the file; events `rec-stats`, `rec-done`.
- `preview.rs` — small live picture for the window; `shape.rs`, `boot.rs` — window outline and splash
  (from VideoSqueeze); `main.rs` — commands, hotkeys, panic log (`%TEMP%\ScreenRec.log`).

## Window — `ui/`
`index.html`, `splash.html`; `css/` from VideoSqueeze plus `rec.css` (viewfinder, readouts, meters,
recordings); `js/app.js` (states, settings, events), `select.js`, `shape.js`, `guard.js` (no browser menu
or keys), `splash.js`, `format.js`, `tauri.js`. Icons: `py tools/icon/make_icon.py`.

## Checks
- `cargo run --release --example check -- <file> [frame.jpg]` — reads a recording back: tracks, every
  frame decoded, frame gaps, audio loudness per 100 ms, a frame from the middle.
- `cargo run --release --example bench` — grab / convert / encode time per frame on this machine.

## Build
```
cargo tauri build
```
If Windows locks cargo's files in the project folder (os error 32), build with `CARGO_TARGET_DIR` outside it.

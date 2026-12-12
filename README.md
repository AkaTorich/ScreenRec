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
- Sound devices: each of SYSTEM SOUND and MICROPHONE is OFF or one device — any Windows output (what it
  plays), any Windows input, or input channels of an ASIO card, as a stereo pair or one channel, named as
  the driver names them. ASIO has no capture of outputs: what programs play through the card comes back on
  its loopback inputs, if it has them (MiniFuse: LOOPBACK L/R carry what is sent to the LOOPBACK output).
  Two sources on one ASIO card share one stream.
- Live screen picture, time, file size, real frame rate and dropped frames, sound meters, encoder load in
  the status bar. The list of recordings (length and size read from the files): double-click plays,
  SHOW IN FOLDER.

## How it works — `src/`
- `capture.rs` — monitors (EnumDisplayMonitors) and `Grabber`: GDI BitBlt/StretchBlt into a DIB, cursor
  drawn with DrawIconEx.
- `yuv.rs` — BGRA → YUV 4:2:0 in integers, rows in parallel (BT.709 from 720 lines); JPEG preview.
- `audio.rs` — devices through cpal: WASAPI loopback of an output, WASAPI inputs, ASIO input channels
  (feature `asio`; channel names from `ASIOGetChannelInfo`); each source resampled to 48 kHz stereo into a
  queue; the mixer takes as much as the clock advanced, silence when a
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
- `examples/asio_probe.rs` (with `--features asio`) — peaks of every ASIO input channel; `play:<output>`
  plays a test tone into a Windows output, `wasapi:<input>` / `out:<output>` probe Windows devices.

## Build
```
powershell -ExecutionPolicy Bypass -File tools\build.ps1        # installer, with ASIO
powershell -ExecutionPolicy Bypass -File tools\build.ps1 dev    # debug exe, with ASIO
cargo tauri build                                                # without ASIO
```
ASIO needs libclang (LLVM, or `py -m pip install libclang`) and the Steinberg ASIO SDK, which asio-sys
downloads to `%TEMP%\asio_sdk`; the script sets the paths the SDK 2.3.5 headers need.
If Windows locks cargo's files in the project folder (os error 32), build with `CARGO_TARGET_DIR` outside it.

# compose

A minimal desktop audio editor built with Rust and egui. Open a file, keep the
part you want, adjust its sound, and export a new copy.

- Open audio with the native file picker or drag and drop.
- View the original waveform and trim by start/end time in seconds.
- Adjust volume, add fades at both ends, and toggle an adjustable echo.
- Preview the selected region with the current effects; enable Loop to repeat it.
- Click the waveform to position the playhead or seek during playback.
- Follow the system light/dark theme automatically.
- Export WAV, MP3, FLAC, M4A (AAC), Ogg Vorbis, Opus, AIFF, or raw AAC.
- Original files are preserved; export requires a new filename.

## Run

Install Rust and **FFmpeg**, including `ffmpeg`, `ffprobe`, and `ffplay`, and
make those tools available on `PATH`. On macOS, `brew install ffmpeg` supplies
them. On Linux, install your distribution's FFmpeg package. On Windows, add
the `bin` directory of a full FFmpeg build to `PATH`.

```sh
cargo run --release
```

Compose runs on macOS, Linux, and Windows. Linux source builds need the system
development libraries used by egui/winit (X11/Wayland and OpenGL).

Input support follows your FFmpeg installation, including the common formats
above and WMA. Output codecs must be present in your FFmpeg build. Ogg export prefers
libvorbis and falls back to FFmpeg’s built-in stereo Vorbis encoder. Tools are
external dependencies and are not bundled with Compose.

Use **Open audio** (Cmd/Ctrl+O), choose a selection, adjust effects, then use
**Play selection** (Space) or **Export audio**. Use **Reset** to restore the full
selection and clear effects. Changes to settings apply the next time playback
starts. The waveform shows the original audio, not the processed result.

Click inside the selection to seek while playing. Clicking outside the selection
stops playback and places the marker at that location. When stopped, playback
starts at the marker if it is inside the selection, otherwise at the selection
start. Loop repeats the whole selection including the echo tail; a brief gap
can occur between repetitions. Stop preview ends looping playback.

Fades are limited to half the selection length. Echo adds a short tail beyond
the selected region. Positive volume gain may clip loud audio; preview first.
Loading and exporting run in background workers. Preview requires a working
system audio output. There is no multitrack editing or project persistence.

## Development

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets --locked -- -D warnings
cargo test --workspace --locked
```

The audio integration test generates a tone, decodes its waveform, trims and
exports it, and checks its duration and source protection. It skips when FFmpeg
is unavailable.

## License

MIT. See [LICENSE](LICENSE). FFmpeg is distributed separately under its own license.

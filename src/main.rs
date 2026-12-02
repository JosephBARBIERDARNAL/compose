#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

mod audio;

use audio::{Edits, Track};
use eframe::egui::{self, Color32, RichText, Stroke, Vec2};
use std::{
    io::{BufRead, BufReader},
    path::PathBuf,
    process::{Child, Command, Stdio},
    sync::mpsc,
    time::Duration,
};

#[derive(Clone, Copy)]
struct Palette {
    background: Color32,
    surface: Color32,
    waveform: Color32,
    selection: Color32,
    accent: Color32,
    muted: Color32,
    playhead: Color32,
}

impl Palette {
    fn new(dark: bool) -> Self {
        if dark {
            Self {
                background: Color32::from_rgb(19, 23, 26),
                surface: Color32::from_rgb(28, 33, 37),
                waveform: Color32::from_rgb(21, 27, 30),
                selection: Color32::from_rgb(34, 57, 49),
                accent: Color32::from_rgb(140, 224, 184),
                muted: Color32::from_rgb(146, 161, 168),
                playhead: Color32::from_rgb(255, 210, 130),
            }
        } else {
            Self {
                background: Color32::from_rgb(242, 245, 244),
                surface: Color32::WHITE,
                waveform: Color32::from_rgb(235, 241, 238),
                selection: Color32::from_rgb(211, 235, 223),
                accent: Color32::from_rgb(24, 111, 77),
                muted: Color32::from_rgb(93, 111, 119),
                playhead: Color32::from_rgb(160, 83, 12),
            }
        }
    }
}

fn configure_theme(ctx: &egui::Context) {
    ctx.set_theme(egui::ThemePreference::System);
    for theme in [egui::Theme::Dark, egui::Theme::Light] {
        let palette = Palette::new(theme == egui::Theme::Dark);
        let mut style = (*ctx.style_of(theme)).clone();
        style.visuals.panel_fill = palette.background;
        style.visuals.window_fill = palette.surface;
        style.visuals.selection.bg_fill = palette.selection;
        style.visuals.selection.stroke = Stroke::new(1.0_f32, palette.accent);
        style.visuals.widgets.active.bg_fill = palette.selection;
        style.visuals.widgets.active.fg_stroke = Stroke::new(1.5_f32, palette.accent);
        for widget in [
            &mut style.visuals.widgets.inactive,
            &mut style.visuals.widgets.hovered,
            &mut style.visuals.widgets.active,
        ] {
            widget.corner_radius = egui::CornerRadius::same(8);
        }
        style.spacing.item_spacing = Vec2::new(12.0, 12.0);
        style.spacing.button_padding = Vec2::new(18.0, 10.0);
        style.spacing.interact_size.y = 32.0;
        style.spacing.slider_width = 210.0;
        ctx.set_style_of(theme, style);
    }
}

fn card(ui: &egui::Ui, palette: Palette) -> egui::Frame {
    egui::Frame::new()
        .fill(palette.surface)
        .corner_radius(14)
        .stroke(Stroke::new(
            1.0_f32,
            ui.visuals().widgets.noninteractive.bg_stroke.color,
        ))
        .inner_margin(20.0)
}

enum Completed {
    Loaded(anyhow::Result<Track>),
    Exported(anyhow::Result<PathBuf>),
}

struct Playback {
    updates: mpsc::Receiver<f64>,
    start: f64,
    end: f64,
    position: f64,
}

struct Compose {
    track: Option<Track>,
    edits: Edits,
    format: String,
    receiver: Option<mpsc::Receiver<Completed>>,
    status: String,
    error: bool,
    player: Option<Child>,
    playback: Option<Playback>,
    cursor: Option<f64>,
    looping: bool,
}

impl Compose {
    fn new(ctx: &egui::Context) -> Self {
        configure_theme(ctx);
        Self {
            track: None,
            edits: Edits::new(0.0),
            format: "wav".into(),
            receiver: None,
            status: "Open an audio file to get started".into(),
            error: false,
            player: None,
            playback: None,
            cursor: None,
            looping: false,
        }
    }

    fn message(&mut self, message: impl Into<String>, error: bool) {
        self.status = message.into();
        self.error = error;
    }

    fn stop(&mut self) {
        self.playback = None;
        if let Some(mut player) = self.player.take() {
            match player.try_wait() {
                Ok(Some(_)) => {}
                _ => {
                    if let Err(e) = player.kill() {
                        self.message(format!("Could not stop preview: {e}"), true);
                    }
                    if let Err(e) = player.wait() {
                        self.message(format!("Could not close preview: {e}"), true);
                    }
                }
            }
        }
    }

    fn open(&mut self, path: PathBuf, ctx: &egui::Context) {
        if self.receiver.is_some() {
            return;
        }
        self.stop();
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.message("Reading audio…", false);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            // Closing the window may drop the receiver before the job finishes.
            if sender.send(Completed::Loaded(audio::load(path))).is_err() {
                return;
            }
            ctx.request_repaint();
        });
    }

    fn pick_file(&mut self, ctx: &egui::Context) {
        if let Some(path) = rfd::FileDialog::new()
            .add_filter(
                "Audio",
                &[
                    "wav", "mp3", "flac", "m4a", "aac", "ogg", "opus", "aif", "aiff", "wma", "mp4",
                ],
            )
            .add_filter("All files", &["*"])
            .pick_file()
        {
            self.open(path, ctx);
        }
    }

    fn preview(&mut self) {
        let position = self
            .cursor
            .filter(|position| *position >= self.edits.start && *position < self.edits.end)
            .unwrap_or(self.edits.start);
        self.preview_from(position);
    }

    fn seek(&mut self, position: f64) {
        let playing = self.player.is_some();
        self.stop();
        self.cursor = Some(position);
        if playing && position >= self.edits.start && position < self.edits.end {
            self.preview_from(position);
        }
    }

    fn preview_from(&mut self, position: f64) {
        self.stop();
        let Some(track) = &self.track else {
            return;
        };
        let filters = match self.edits.filters() {
            // Seek after the effects so fade timing stays tied to the selection.
            Ok(filters) => format!(
                "{filters},atrim=start={},asetpts=PTS-STARTPTS",
                position - self.edits.start
            ),
            Err(e) => {
                self.message(e.to_string(), true);
                return;
            }
        };
        let mut command = Command::new("ffplay");
        #[cfg(test)]
        command.env("SDL_AUDIODRIVER", "dummy");
        match command
            .args([
                "-v",
                "error",
                "-stats",
                "-nodisp",
                "-autoexit",
                "-af",
                &filters,
            ])
            .arg(&track.path)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
        {
            Ok(mut player) => {
                let (sender, updates) = mpsc::channel();
                if let Some(stderr) = player.stderr.take() {
                    std::thread::spawn(move || {
                        let mut reader = BufReader::new(stderr);
                        let mut report = Vec::new();
                        loop {
                            report.clear();
                            match reader.read_until(b'\r', &mut report) {
                                Ok(0) | Err(_) => break,
                                Ok(_) => {
                                    if let Some(position) =
                                        playback_clock(&String::from_utf8_lossy(&report))
                                        && sender.send(position).is_err()
                                    {
                                        break;
                                    }
                                }
                            }
                        }
                    });
                }
                self.playback = Some(Playback {
                    updates,
                    start: position,
                    end: self.edits.end,
                    position,
                });
                self.cursor = Some(position);
                self.player = Some(player);
                self.message("Playing selection with current effects", false);
            }
            Err(e) => self.message(format!("Preview requires ffplay on PATH: {e}"), true),
        }
    }

    fn export(&mut self, ctx: &egui::Context) {
        let Some(track) = &self.track else {
            return;
        };
        let stem = track.path.file_stem().unwrap_or_default().to_string_lossy();
        let Some(mut destination) = rfd::FileDialog::new()
            .set_file_name(format!("{stem}-edited.{}", self.format))
            .add_filter(self.format.to_uppercase(), &[&self.format])
            .save_file()
        else {
            return;
        };
        destination.set_extension(&self.format);
        let source = track.path.clone();
        let edits = self.edits.clone();
        let format = self.format.clone();
        self.stop();
        let (sender, receiver) = mpsc::channel();
        self.receiver = Some(receiver);
        self.message("Exporting audio…", false);
        let ctx = ctx.clone();
        std::thread::spawn(move || {
            let result =
                audio::export(&source, &destination, &edits, &format).map(|()| destination);
            if sender.send(Completed::Exported(result)).is_err() {
                return;
            }
            ctx.request_repaint();
        });
    }

    fn poll(&mut self) {
        if let Some(receiver) = &self.receiver {
            match receiver.try_recv() {
                Ok(result) => {
                    self.receiver = None;
                    match result {
                        Completed::Loaded(Ok(track)) => {
                            self.edits = Edits::new(track.duration);
                            self.track = Some(track);
                            self.cursor = None;
                            self.message("Ready · your original file stays untouched", false);
                        }
                        Completed::Exported(Ok(path)) => {
                            self.message(format!("Saved {}", path.display()), false)
                        }
                        Completed::Loaded(Err(e)) | Completed::Exported(Err(e)) => {
                            self.message(format!("{e:#}"), true)
                        }
                    }
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.receiver = None;
                    self.message("Audio worker stopped unexpectedly", true);
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
        }
        if let Some(playback) = &mut self.playback {
            for elapsed in playback.updates.try_iter() {
                playback.position = (playback.start + elapsed).clamp(playback.start, playback.end);
                self.cursor = Some(playback.position);
            }
        }
        if let Some(player) = &mut self.player {
            match player.try_wait() {
                Ok(Some(status)) => {
                    self.player = None;
                    self.playback = None;
                    if status.success() && self.looping {
                        self.preview_from(self.edits.start);
                        return;
                    }
                    self.cursor = None;
                    self.message(
                        if status.success() {
                            "Preview finished"
                        } else {
                            "Preview failed. Check your audio device and FFmpeg installation."
                        },
                        !status.success(),
                    );
                }
                Err(e) => {
                    let message = format!("Preview error: {e}");
                    self.stop();
                    self.message(message, true);
                }
                Ok(None) => {}
            }
        }
    }

    fn waveform(&self, ui: &mut egui::Ui, track: &Track) -> Option<f64> {
        let palette = Palette::new(ui.visuals().dark_mode);
        let (rect, response) =
            ui.allocate_exact_size(Vec2::new(ui.available_width(), 190.0), egui::Sense::click());
        let response = response.on_hover_cursor(egui::CursorIcon::PointingHand);
        let seek = if response.clicked() && self.receiver.is_none() {
            response.interact_pointer_pos().map(|pos| {
                ((pos.x - rect.left()) / rect.width()).clamp(0.0, 1.0) as f64 * track.duration
            })
        } else {
            None
        };
        let painter = ui.painter_at(rect);
        painter.rect_filled(rect, 10.0, palette.waveform);
        let left = rect.left() + rect.width() * (self.edits.start / track.duration) as f32;
        let right = rect.left() + rect.width() * (self.edits.end / track.duration) as f32;
        painter.rect_filled(
            egui::Rect::from_min_max(
                egui::pos2(left, rect.top()),
                egui::pos2(right, rect.bottom()),
            ),
            0.0,
            palette.selection,
        );
        for (i, peak) in track.peaks.iter().enumerate() {
            let x = rect.left() + rect.width() * i as f32 / track.peaks.len() as f32;
            let height = (peak.sqrt() * 65.0).max(1.0);
            let color = if x >= left && x <= right {
                palette.accent
            } else {
                palette.muted.gamma_multiply(0.5)
            };
            painter.line_segment(
                [
                    egui::pos2(x, rect.center().y - height),
                    egui::pos2(x, rect.center().y + height),
                ],
                Stroke::new(1.0_f32, color),
            );
        }
        for x in [left, right] {
            painter.line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                Stroke::new(2.0_f32, palette.accent),
            );
        }
        if let Some(position) = seek.or(self.cursor) {
            let x = rect.left() + rect.width() * (position / track.duration) as f32;
            let color = palette.playhead;
            painter.line_segment(
                [egui::pos2(x, rect.top()), egui::pos2(x, rect.bottom())],
                Stroke::new(2.0_f32, color),
            );
            painter.circle_filled(egui::pos2(x, rect.top() + 5.0), 4.0, color);
        }
        ui.horizontal(|ui| {
            ui.small("0:00");
            if let Some(position) = seek.or(self.cursor) {
                ui.label(RichText::new(time(position)).color(palette.playhead));
            }
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                ui.small(time(track.duration));
            });
        });
        seek
    }
}

impl eframe::App for Compose {
    fn update(&mut self, ctx: &egui::Context, _: &mut eframe::Frame) {
        self.poll();
        let busy = self.receiver.is_some();
        if self.player.is_some() {
            ctx.request_repaint_after(Duration::from_millis(16));
        } else if busy {
            ctx.request_repaint_after(Duration::from_millis(100));
        }
        let dropped = ctx.input(|i| i.raw.dropped_files.iter().find_map(|f| f.path.clone()));
        if let Some(path) = dropped {
            self.open(path, ctx);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::COMMAND, egui::Key::O)) && !busy {
            self.pick_file(ctx);
        }
        if ctx.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Space))
            && !busy
            && !ctx.wants_keyboard_input()
        {
            if self.player.is_some() {
                self.stop();
            } else {
                self.preview();
            }
        }
        let palette = Palette::new(ctx.style().visuals.dark_mode);
        egui::TopBottomPanel::top("header")
            .frame(
                egui::Frame::new()
                    .fill(palette.surface)
                    .inner_margin(egui::Margin::symmetric(28, 18)),
            )
            .show(ctx, |ui| {
                ui.horizontal(|ui| {
                    ui.label(
                        RichText::new("compose")
                            .size(28.0)
                            .strong()
                            .color(palette.accent),
                    );
                    ui.label(RichText::new("A little room for sound").color(palette.muted));
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(!busy, egui::Button::new("Open audio"))
                            .clicked()
                        {
                            self.pick_file(ctx);
                        }
                    });
                });
            });
        egui::TopBottomPanel::bottom("status")
            .frame(egui::Frame::new().inner_margin(egui::Margin::symmetric(28, 14)))
            .show(ctx, |ui| {
                ui.horizontal_wrapped(|ui| {
                    if busy {
                        ui.spinner();
                    }
                    ui.label(RichText::new(&self.status).small().color(if self.error {
                        ui.visuals().error_fg_color
                    } else {
                        palette.muted
                    }));
                });
            });
        egui::CentralPanel::default().frame(egui::Frame::new().fill(palette.background).inner_margin(28.0)).show(ctx, |ui| {
            egui::ScrollArea::vertical().show(ui, |ui| {
                let Some(track) = &self.track else {
                    ui.add_space(70.0);
                    card(ui, palette).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.add_space(32.0);
                        ui.vertical_centered(|ui| {
                            ui.label(RichText::new("Make a little change.").size(34.0).strong());
                            ui.label(RichText::new("Trim a moment. Turn it up. Give it some space.").color(palette.muted));
                            ui.add_space(24.0);
                            if ui.add_enabled(!busy, egui::Button::new("Choose an audio file").min_size(Vec2::new(210.0, 46.0))).clicked() { self.pick_file(ctx); }
                            ui.label(RichText::new("or drop one here").small().color(palette.muted));
                            ui.add_space(20.0);
                            ui.small("WAV · MP3 · FLAC · M4A · AAC · OGG · OPUS · AIFF");
                        });
                        ui.add_space(32.0);
                    });
                    return;
                };
                let duration = track.duration;
                let mut seek = None;
                card(ui, palette).show(ui, |ui| {
                    ui.set_width(ui.available_width());
                    ui.heading(track.path.file_name().unwrap_or_default().to_string_lossy());
                    ui.label(RichText::new(format!("{}  ·  Original waveform", time(duration))).small().color(palette.muted));
                    ui.add_space(4.0);
                    seek = self.waveform(ui, track);
                });
                if let Some(position) = seek { self.seek(position); }
                ui.add_space(4.0);
                ui.add_enabled_ui(!busy, |ui| {
                    card(ui, palette).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.horizontal_wrapped(|ui| {
                            if ui.button(if self.player.is_some() { "Stop preview" } else { "Play selection" }).clicked() {
                                if self.player.is_some() { self.stop(); } else { self.preview(); }
                            }
                            ui.checkbox(&mut self.looping, "Loop").on_hover_text("Repeat the selected region, including its echo tail");
                            if ui.button("Reset").clicked() { self.stop(); self.edits = Edits::new(duration); self.cursor = None; }
                            ui.separator();
                            egui::ComboBox::from_id_salt("format").selected_text(self.format.to_uppercase()).width(72.0).show_ui(ui, |ui| {
                                for format in audio::FORMATS { ui.selectable_value(&mut self.format, format.into(), format.to_uppercase()); }
                            });
                            let label = RichText::new("Export audio").color(if ui.visuals().dark_mode { Color32::from_rgb(15, 42, 30) } else { Color32::WHITE });
                            if ui.add(egui::Button::new(label).fill(palette.accent)).clicked() { self.export(ctx); }
                        });
                    });
                    ui.add_space(4.0);
                    card(ui, palette).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Selection").size(18.0).strong());
                        ui.horizontal_wrapped(|ui| {
                            ui.label("From");
                            ui.add(egui::DragValue::new(&mut self.edits.start).speed(0.05).range(0.0..=(self.edits.end - 0.001).max(0.0)).suffix(" s"));
                            ui.label("to");
                            ui.add(egui::DragValue::new(&mut self.edits.end).speed(0.05).range((self.edits.start + 0.001).min(duration)..=duration).suffix(" s"));
                            ui.label(RichText::new(format!("{} selected", time(self.edits.end - self.edits.start))).color(palette.muted));
                        });
                        ui.add(egui::Slider::new(&mut self.edits.start, 0.0..=(self.edits.end - 0.001).max(0.0)).text("Start · seconds"));
                        ui.add(egui::Slider::new(&mut self.edits.end, (self.edits.start + 0.001).min(duration)..=duration).text("End · seconds"));
                    });
                    ui.add_space(4.0);
                    card(ui, palette).show(ui, |ui| {
                        ui.set_width(ui.available_width());
                        ui.label(RichText::new("Sound").size(18.0).strong());
                        ui.add(egui::Slider::new(&mut self.edits.volume, -36.0..=12.0).text("Volume · dB"));
                        ui.add(egui::Slider::new(&mut self.edits.fade, 0.0..=5.0).text("Fade in & out · seconds"));
                        ui.checkbox(&mut self.edits.echo, "Echo");
                        if self.edits.echo {
                            ui.add(egui::Slider::new(&mut self.edits.delay, 40.0..=1000.0).text("Delay · ms"));
                            ui.add(egui::Slider::new(&mut self.edits.decay, 0.05..=0.8).text("Echo amount"));
                        }
                    });
                    ui.label(RichText::new("Click the waveform to position the playhead. Space to play / stop.").small().color(palette.muted));
                });
            });
        });
    }
}

impl Drop for Compose {
    fn drop(&mut self) {
        self.stop();
    }
}

// ffplay reports the audio clock in seconds, separated by carriage returns.
fn playback_clock(report: &str) -> Option<f64> {
    let line = report.lines().last()?;
    if !line.contains("aq=") {
        return None;
    }
    let seconds: f64 = line.split_whitespace().next()?.parse().ok()?;
    (seconds.is_finite() && seconds >= 0.0).then_some(seconds)
}

fn time(seconds: f64) -> String {
    let minutes = (seconds / 60.0).floor();
    format!("{minutes:.0}:{:04.1}", seconds % 60.0)
}

fn main() -> eframe::Result {
    eframe::run_native(
        "compose",
        eframe::NativeOptions {
            viewport: egui::ViewportBuilder::default()
                .with_inner_size([850.0, 800.0])
                .with_min_inner_size([620.0, 600.0]),
            ..Default::default()
        },
        Box::new(|cc| Ok(Box::new(Compose::new(&cc.egui_ctx)))),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn follows_system_theme_changes() {
        let ctx = egui::Context::default();
        configure_theme(&ctx);
        for theme in [egui::Theme::Light, egui::Theme::Dark, egui::Theme::Light] {
            let output = ctx.run(
                egui::RawInput {
                    system_theme: Some(theme),
                    ..Default::default()
                },
                |_| {},
            );
            drop(output);
            assert_eq!(ctx.style().visuals.dark_mode, theme == egui::Theme::Dark);
            assert_eq!(
                ctx.style().visuals.panel_fill,
                Palette::new(theme == egui::Theme::Dark).background
            );
        }
    }

    #[test]
    fn waveform_click_positions_stopped_cursor() -> anyhow::Result<()> {
        let ctx = egui::Context::default();
        let mut app = Compose::new(&ctx);
        let track = Track {
            path: PathBuf::from("test.wav"),
            duration: 10.0,
            peaks: vec![0.2; 100],
        };
        let position = egui::pos2(300.0, 60.0);
        let mut seek = None;
        // Establish widget geometry before delivering pointer events.
        let output = ctx.run(
            egui::RawInput {
                screen_rect: Some(egui::Rect::from_min_size(
                    egui::Pos2::ZERO,
                    Vec2::new(600.0, 400.0),
                )),
                ..Default::default()
            },
            |ctx| {
                egui::CentralPanel::default().show(ctx, |ui| {
                    app.waveform(ui, &track);
                });
            },
        );
        drop(output);
        for pressed in [true, false] {
            let output = ctx.run(
                egui::RawInput {
                    screen_rect: Some(egui::Rect::from_min_size(
                        egui::Pos2::ZERO,
                        Vec2::new(600.0, 400.0),
                    )),
                    events: vec![
                        egui::Event::PointerMoved(position),
                        egui::Event::PointerButton {
                            pos: position,
                            button: egui::PointerButton::Primary,
                            pressed,
                            modifiers: egui::Modifiers::NONE,
                        },
                    ],
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default().show(ctx, |ui| {
                        seek = app.waveform(ui, &track).or(seek);
                    });
                },
            );
            drop(output);
        }
        let position = seek.ok_or_else(|| anyhow::anyhow!("waveform click did not seek"))?;
        anyhow::ensure!(
            (position - 5.0).abs() < 0.1,
            "click mapped to incorrect time"
        );
        app.seek(position);
        anyhow::ensure!(
            app.cursor
                .is_some_and(|cursor| (cursor - position).abs() < 0.001)
                && app.player.is_none(),
            "stopped seek started playback or lost cursor"
        );
        Ok(())
    }

    #[test]
    fn preview_seek_and_loop_restart() -> anyhow::Result<()> {
        if Command::new("ffplay").arg("-version").output().is_err()
            || Command::new("ffmpeg").arg("-version").output().is_err()
        {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("tone.wav");
        let output = Command::new("ffmpeg")
            .args([
                "-v",
                "error",
                "-f",
                "lavfi",
                "-i",
                "sine=frequency=440:duration=1",
            ])
            .arg(&source)
            .output()?;
        anyhow::ensure!(output.status.success(), "could not generate test audio");
        let ctx = egui::Context::default();
        let mut app = Compose::new(&ctx);
        app.track = Some(audio::load(source)?);
        app.edits = Edits::new(1.0);
        app.looping = true;
        app.preview_from(0.5);
        let deadline = std::time::Instant::now() + Duration::from_secs(8);
        let mut moved = false;
        let mut looped = false;
        while std::time::Instant::now() < deadline {
            app.poll();
            if let Some(playback) = &app.playback {
                moved |= playback.start > 0.4 && playback.position > 0.6;
                if moved && playback.start < 0.01 {
                    looped = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        anyhow::ensure!(moved, "seeked preview clock did not advance");
        anyhow::ensure!(looped, "preview did not loop back to selection start");
        app.looping = false;
        app.seek(0.7);
        anyhow::ensure!(
            app.playback
                .as_ref()
                .is_some_and(|p| (p.start - 0.7).abs() < 0.01),
            "playing seek did not restart from click"
        );
        app.stop();
        anyhow::ensure!(
            app.player.is_none() && app.playback.is_none(),
            "stop did not end loop playback"
        );
        Ok(())
    }
}

use anyhow::{Context, Result, ensure};
use std::{
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

pub struct Track {
    pub path: PathBuf,
    pub duration: f64,
    pub peaks: Vec<f32>,
}

#[derive(Clone)]
pub struct Edits {
    pub start: f64,
    pub end: f64,
    pub volume: f64,
    pub fade: f64,
    pub echo: bool,
    pub delay: f64,
    pub decay: f64,
}

impl Edits {
    pub fn new(duration: f64) -> Self {
        Self {
            start: 0.0,
            end: duration,
            volume: 0.0,
            fade: 0.0,
            echo: false,
            delay: 300.0,
            decay: 0.35,
        }
    }

    pub fn filters(&self) -> Result<String> {
        ensure!(
            self.start.is_finite()
                && self.end.is_finite()
                && self.start >= 0.0
                && self.end > self.start,
            "select a non-empty time range"
        );
        let mut filters = vec![format!(
            "atrim=start={}:end={},asetpts=PTS-STARTPTS,volume={}dB",
            self.start, self.end, self.volume
        )];
        if self.fade > 0.0 {
            let fade = self.fade.min((self.end - self.start) / 2.0);
            filters.push(format!(
                "afade=t=in:d={fade},afade=t=out:st={}:d={fade}",
                self.end - self.start - fade
            ));
        }
        if self.echo {
            filters.push(format!("aecho=0.8:0.88:{}:{}", self.delay, self.decay));
        }
        Ok(filters.join(","))
    }
}

fn checked_output(command: &mut Command) -> Result<std::process::Output> {
    let output = command
        .output()
        .context("could not start FFmpeg tools; install FFmpeg and add it to PATH")?;
    ensure!(
        output.status.success(),
        "{}",
        String::from_utf8_lossy(&output.stderr).trim()
    );
    Ok(output)
}

pub fn load(path: PathBuf) -> Result<Track> {
    let output = checked_output(
        Command::new("ffprobe")
            .args([
                "-v",
                "error",
                "-show_entries",
                "format=duration",
                "-of",
                "default=noprint_wrappers=1:nokey=1",
            ])
            .arg(&path),
    )?;
    let duration: f64 = String::from_utf8_lossy(&output.stdout)
        .trim()
        .parse()
        .context("could not determine audio duration")?;
    ensure!(
        duration.is_finite() && duration > 0.0,
        "audio has no valid duration"
    );
    // Stream low-resolution mono samples so long files do not fill memory.
    let mut child = Command::new("ffmpeg")
        .args(["-v", "error", "-nostdin", "-i"])
        .arg(&path)
        .args([
            "-map", "0:a:0", "-ac", "1", "-ar", "2000", "-f", "f32le", "-",
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("could not decode waveform")?;
    let mut peaks = vec![0.0_f32; 1000];
    let mut sample = [0_u8; 4];
    let mut index = 0_usize;
    let read_result = (|| -> Result<()> {
        let mut stream = child.stdout.take().context("decoder output unavailable")?;
        loop {
            match stream.read_exact(&mut sample) {
                Ok(()) => {
                    #[expect(
                        clippy::cast_sign_loss,
                        reason = "sample index and validated duration are nonnegative"
                    )]
                    let bucket = ((index as f64 / (duration * 2000.0)) * 1000.0).floor() as usize;
                    if let Some(peak) = peaks.get_mut(bucket.min(999)) {
                        *peak = peak.max(f32::from_le_bytes(sample).abs().min(1.0));
                    }
                    index += 1;
                }
                Err(e) if e.kind() == std::io::ErrorKind::UnexpectedEof => break,
                Err(e) => return Err(e.into()),
            }
        }
        Ok(())
    })();
    let status = child.wait().context("could not wait for decoder")?;
    read_result?;
    ensure!(
        status.success() && index > 0,
        "file could not be decoded as audio"
    );
    Ok(Track {
        path,
        duration,
        peaks,
    })
}

pub const FORMATS: [&str; 8] = ["wav", "mp3", "flac", "m4a", "ogg", "opus", "aiff", "aac"];

pub fn export(source: &Path, destination: &Path, edits: &Edits, format: &str) -> Result<()> {
    ensure!(
        !destination.exists(),
        "choose a new filename; existing files are never overwritten"
    );
    ensure!(FORMATS.contains(&format), "unsupported output format");
    let parent = destination
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let temporary = tempfile::Builder::new()
        .prefix(".compose-")
        .suffix(&format!(".{format}"))
        .tempfile_in(parent)?;
    let native_vorbis = if format == "ogg" {
        let encoders = checked_output(Command::new("ffmpeg").args(["-hide_banner", "-encoders"]))?;
        !String::from_utf8_lossy(&encoders.stdout)
            .split_whitespace()
            .any(|word| word == "libvorbis")
    } else {
        false
    };
    let codec = match format {
        "wav" => "pcm_s16le",
        "aiff" => "pcm_s16be",
        "mp3" => "libmp3lame",
        "flac" => "flac",
        "ogg" if native_vorbis => "vorbis",
        "ogg" => "libvorbis",
        "opus" => "libopus",
        _ => "aac",
    };
    let mut command = Command::new("ffmpeg");
    command
        .args(["-v", "error", "-nostdin", "-y", "-i"])
        .arg(source)
        .args([
            "-map",
            "0:a:0",
            "-vn",
            "-af",
            &edits.filters()?,
            "-c:a",
            codec,
        ]);
    if native_vorbis {
        // FFmpeg's built-in Vorbis encoder requires stereo and explicit opt-in.
        command.args(["-strict", "experimental", "-ac", "2"]);
    }
    checked_output(command.arg(temporary.path()))?;
    temporary
        .persist_noclobber(destination)
        .context("could not save output file")?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rejects_empty_selection() -> Result<()> {
        ensure!(
            Edits::new(0.0).filters().is_err(),
            "empty selection accepted"
        );
        Ok(())
    }

    #[test]
    fn fades_fit_short_selection_and_echo_follows_trim() -> Result<()> {
        let mut edits = Edits::new(1.0);
        edits.fade = 3.0;
        edits.echo = true;
        let filters = edits.filters()?;
        ensure!(
            filters.contains("afade=t=in:d=0.5,afade=t=out:st=0.5:d=0.5"),
            "incorrect fade timing"
        );
        ensure!(
            filters.ends_with("aecho=0.8:0.88:300:0.35"),
            "incorrect echo ordering"
        );
        Ok(())
    }

    #[test]
    fn real_audio_roundtrip_and_source_protection() -> Result<()> {
        if Command::new("ffmpeg").arg("-version").output().is_err() {
            return Ok(());
        }
        let dir = tempfile::tempdir()?;
        let source = dir.path().join("tone.wav");
        checked_output(
            Command::new("ffmpeg")
                .args([
                    "-v",
                    "error",
                    "-f",
                    "lavfi",
                    "-i",
                    "sine=frequency=440:duration=2",
                ])
                .arg(&source),
        )?;
        let track = load(source.clone())?;
        ensure!(
            (track.duration - 2.0).abs() < 0.01,
            "incorrect input duration"
        );
        ensure!(track.peaks.iter().any(|p| *p > 0.1), "empty waveform");
        let mut edits = Edits::new(track.duration);
        edits.start = 0.5;
        edits.end = 1.5;
        edits.volume = -6.0;
        let destination = dir.path().join("edited.flac");
        export(&source, &destination, &edits, "flac")?;
        let edited = load(destination)?;
        ensure!(
            (edited.duration - 1.0).abs() < 0.01,
            "incorrect trimmed duration"
        );
        ensure!(
            edited.peaks.iter().all(|p| *p < 0.07),
            "volume did not decrease"
        );
        ensure!(
            export(&source, &source, &edits, "wav").is_err(),
            "source overwrite allowed"
        );
        edits.echo = true;
        edits.fade = 0.1;
        for format in FORMATS {
            let output = dir.path().join(format!("effects.{format}"));
            export(&source, &output, &edits, format)?;
            let processed = load(output)?;
            ensure!(
                processed.duration > 1.2 && processed.duration < 1.6,
                "incorrect echo tail for {format}: {}",
                processed.duration
            );
        }
        Ok(())
    }
}

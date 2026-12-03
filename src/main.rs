mod attach;
mod audio;
mod browser;
mod calibrate;
mod chart;
mod game;
mod guitar;
mod input;
mod instrument;
mod playback;
mod remote;
mod render;
mod results;
mod session;
mod settings;

use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use instrument::{DIFFICULTIES, Instrument, Parts};

pub fn config_dir() -> Option<PathBuf> {
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .map(|p| p.join("fretline"))
}

/// Atomically write `bytes` to `path` via a temp file in the same directory.
pub fn atomic_write(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent)?;
    let mut tmp = tempfile::NamedTempFile::new_in(parent)?;
    tmp.write_all(bytes)?;
    tmp.as_file().sync_data()?;
    tmp.persist(path).map_err(|e| e.error)?;
    Ok(())
}

/// Respect the `no-color.org` convention: only a non-empty `NO_COLOR` disables color.
pub fn color_enabled() -> bool {
    env::var_os("NO_COLOR").is_none_or(|v| v.is_empty())
}

/// Strip terminal control characters from untrusted chart/device metadata.
pub fn clean_text(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn inspect(dir: &Path) -> Result<(), String> {
    let mut chart = chart::load_chart(dir)?;
    chart::apply_song_ini(dir, &mut chart.meta)?;
    let mut audio = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let entry = entry.map_err(|e| e.to_string())?;
        let path = entry.path();
        let is_file = entry.file_type().is_ok_and(|t| t.is_file())
            || (entry.file_type().is_ok_and(|t| t.is_symlink()) && path.is_file());
        if is_file
            && let Some(ext) = path.extension().and_then(|s| s.to_str())
            && ["ogg", "opus", "mp3", "wav", "flac"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        {
            audio.push(entry.file_name().to_string_lossy().into_owned());
        }
    }
    audio.sort();
    println!(
        "Title: {}",
        chart
            .meta
            .name
            .as_deref()
            .map(clean_text)
            .unwrap_or_else(|| "(unknown)".into())
    );
    println!(
        "Artist: {}",
        chart
            .meta
            .artist
            .as_deref()
            .map(clean_text)
            .unwrap_or_else(|| "(unknown)".into())
    );
    if chart.tracks.is_empty() {
        println!("No supported five-fret parts found");
    }
    for (part, levels) in chart.tracks {
        for (difficulty, ticks) in DIFFICULTIES.iter().zip(levels) {
            if !ticks.is_empty() {
                println!("{part} ({difficulty}): {} notes", ticks.len());
            }
        }
    }
    println!(
        "Audio files: {}",
        if audio.is_empty() {
            "(none found)".into()
        } else {
            audio.join(", ")
        }
    );
    Ok(())
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Riff {
    pub start: f64,
    pub end: f64,
    pub passes: u32,
}

fn options(args: &[String]) -> Result<(Option<&str>, Option<Riff>), String> {
    let (level, rest) = match args.split_first() {
        Some((s, rest)) if !s.starts_with('-') => (Some(s.as_str()), rest),
        _ => (None, args),
    };
    if rest.is_empty() {
        return Ok((level, None));
    }
    if !(rest.len() == 3 || rest.len() == 4) || rest[0] != "--loop" {
        return Err("expected [difficulty] [--loop START END [PASSES]]".into());
    }
    let seconds = |s: &str| {
        s.parse::<f64>()
            .ok()
            .filter(|v| v.is_finite() && *v >= 0.)
            .ok_or("expected nonnegative seconds")
    };
    let start = seconds(&rest[1])?;
    let end = seconds(&rest[2])?;
    if end <= start {
        return Err("loop end must be after start".into());
    }
    let passes = rest
        .get(3)
        .map_or(Ok(3), |s| s.parse::<u32>())
        .map_err(|_| "invalid pass count")?;
    if passes == 0 {
        return Err("loop needs at least one pass".into());
    }
    Ok((level, Some(Riff { start, end, passes })))
}

const HELP: &str = "\
fretline — Linux terminal five-fret rhythm game

Usage:
  fretline browse [library-folder|server-url]
  fretline play <song-folder> [lead|bass|rhythm|coop] [difficulty] [--loop START END [PASSES]]
  fretline preview <song-folder> [lead|bass|rhythm|coop] [difficulty] [--loop START END [PASSES]]
  fretline inspect <song-folder>
  fretline calibrate
  fretline server [server-url|off]
  fretline attach --player 2
  fretline --version | -V
  fretline --help | -h

Environment variables:
  FRETLINE_KEYBOARD_ONLY=1   Skip guitar discovery and mapping
  FRETLINE_JOYSTICK=PATH     Explicit /dev/input/jsN controller device
  FRETLINE_REMAP=1           Replace saved controller bindings on launch
  FRETLINE_SCROLL=8..30      Highway scroll speed in rows/sec (default: 20)
  FRETLINE_FPS=15..120       Target redraw rate (default: 60)
  FRETLINE_OFFSET_MS=MS      Override saved audio offset (-2000..2000)
  NO_COLOR=1                 Disable terminal lane colors";

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let result = match (args.next(), args.next()) {
        (Some(cmd), None) if cmd == "--help" || cmd == "-h" => {
            println!("{HELP}");
            Ok(())
        }
        (Some(cmd), None) if cmd == "--version" || cmd == "-V" => {
            println!("fretline {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        (Some(cmd), None) if cmd == "calibrate" => calibrate::run(),
        (Some(cmd), arg) if cmd == "server" && args.len() == 0 => remote::configure(arg.as_deref()),
        (Some(cmd), Some(flag))
            if cmd == "attach"
                && flag == "--player"
                && args.len() == 1
                && args.next().is_some_and(|s| s == "2") =>
        {
            attach::run()
        }
        (Some(cmd), dir) if cmd == "browse" && args.len() == 0 => {
            browser::run(dir.as_deref().map(Path::new))
        }
        (Some(cmd), Some(dir)) if cmd == "inspect" && args.len() == 0 => inspect(Path::new(&dir)),
        (Some(cmd), Some(dir)) if cmd == "preview" || cmd == "play" => {
            let opts: Vec<_> = args.map(|s| s.to_string_lossy().into_owned()).collect();
            let part = opts.first().and_then(|s| Instrument::from_cli(s));
            options(&opts[usize::from(part.is_some())..]).and_then(|(level, riff)| {
                session::run(Path::new(&dir), cmd == "play", part, level, riff)
            })
        }
        _ => {
            eprintln!("Usage: fretline <browse|play|preview|inspect|calibrate|server|attach> ...");
            eprintln!("Run `fretline --help` for full usage.");
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("fretline: {e}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_loop_options_and_rejects_invalid_ranges() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        assert_eq!(options(&s(&[])).unwrap(), (None, None));
        assert_eq!(options(&s(&["expert"])).unwrap(), (Some("expert"), None));
        assert_eq!(
            options(&s(&["hard", "--loop", "10", "20"])).unwrap(),
            (
                Some("hard"),
                Some(Riff {
                    start: 10.0,
                    end: 20.0,
                    passes: 3
                })
            )
        );
        assert_eq!(
            options(&s(&["--loop", "5.5", "12", "1"])).unwrap(),
            (
                None,
                Some(Riff {
                    start: 5.5,
                    end: 12.0,
                    passes: 1
                })
            )
        );
        assert!(options(&s(&["--loop", "20", "10"])).is_err());
        assert!(options(&s(&["--loop", "10", "20", "0"])).is_err());
        assert!(options(&s(&["--loop", "-1", "5"])).is_err());
        assert!(options(&s(&["--bad"])).is_err());
    }
}

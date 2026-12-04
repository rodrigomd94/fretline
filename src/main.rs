mod art;
mod attach;
mod audio;
mod browser;
mod calibrate;
mod chart;
mod game;
mod guitar;
mod input;
mod instrument;
mod mixer;
mod playback;
mod record;
mod remote;
mod render;
mod results;
mod session;
mod settings;
mod tab;
mod theme;

use std::{
    env, fs,
    io::{self, Write},
    path::{Path, PathBuf},
    process::ExitCode,
};

use instrument::{DIFFICULTIES, Instrument, Parts};
use serde::Serialize;
use session::PlayOptions;
use theme::Theme;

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

#[derive(Serialize)]
struct InspectPart {
    instrument: String,
    difficulty: &'static str,
    notes: usize,
}

#[derive(Serialize)]
struct InspectReport {
    title: Option<String>,
    artist: Option<String>,
    hash: String,
    parts: Vec<InspectPart>,
    audio: Vec<String>,
}

fn inspect(dir: &Path, json: bool) -> Result<(), String> {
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
    let title = chart.meta.name.as_deref().map(clean_text);
    let artist = chart.meta.artist.as_deref().map(clean_text);
    if json {
        let mut parts = Vec::new();
        for (part, levels) in chart.tracks {
            for (difficulty, ticks) in DIFFICULTIES.iter().zip(levels) {
                if !ticks.is_empty() {
                    parts.push(InspectPart {
                        instrument: part.to_string(),
                        difficulty,
                        notes: ticks.len(),
                    });
                }
            }
        }
        let report = InspectReport {
            title,
            artist,
            hash: format!("{:016x}", chart.hash),
            parts,
            audio,
        };
        let text = serde_json::to_string_pretty(&report).map_err(|e| e.to_string())?;
        println!("{text}");
        return Ok(());
    }
    println!("Title: {}", title.as_deref().unwrap_or("(unknown)"));
    println!("Artist: {}", artist.as_deref().unwrap_or("(unknown)"));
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

fn parse_seconds(s: &str) -> Result<f64, String> {
    s.parse::<f64>()
        .ok()
        .filter(|v| v.is_finite() && *v >= 0.)
        .ok_or_else(|| "expected nonnegative seconds".into())
}

struct ParsedPlayArgs<'a> {
    level: Option<&'a str>,
    riff: Option<Riff>,
    opts: PlayOptions,
}

fn parse_play_args(args: &[String]) -> Result<ParsedPlayArgs<'_>, String> {
    let mut i = 0;
    let level = if args.first().is_some_and(|s| !s.starts_with('-')) {
        i = 1;
        Some(args[0].as_str())
    } else {
        None
    };
    let mut riff = None;
    let mut opts = PlayOptions::default();
    while i < args.len() {
        match args[i].as_str() {
            "--json" => {
                opts.json = true;
                i += 1;
            }
            "--theme" => {
                let raw = args
                    .get(i + 1)
                    .ok_or("--theme requires default, crt, amber, synthwave, or stealth")?;
                opts.theme = Some(
                    Theme::parse(raw)
                        .ok_or("--theme must be default, crt, amber, synthwave, or stealth")?,
                );
                i += 2;
            }
            "--speed" => {
                let raw = args
                    .get(i + 1)
                    .ok_or("--speed requires a percentage between 50 and 100")?;
                let pct = raw
                    .trim_end_matches('%')
                    .parse::<u8>()
                    .ok()
                    .filter(|n| (50..=100).contains(n))
                    .ok_or("--speed must be between 50 and 100")?;
                opts.speed = Some(pct);
                i += 2;
            }
            "--record" => {
                let path = args
                    .get(i + 1)
                    .ok_or("--record requires a .cast output path")?;
                opts.record = Some(PathBuf::from(path));
                i += 2;
            }
            "--loop" => {
                if riff.is_some() {
                    return Err("duplicate --loop option".into());
                }
                let start = parse_seconds(
                    args.get(i + 1)
                        .ok_or("expected --loop START END [PASSES]")?,
                )?;
                let end = parse_seconds(
                    args.get(i + 2)
                        .ok_or("expected --loop START END [PASSES]")?,
                )?;
                if end <= start {
                    return Err("loop end must be after start".into());
                }
                i += 3;
                let passes = if args.get(i).is_some_and(|s| !s.starts_with('-')) {
                    let n = args[i].parse::<u32>().map_err(|_| "invalid pass count")?;
                    i += 1;
                    n
                } else {
                    3
                };
                if passes == 0 {
                    return Err("loop needs at least one pass".into());
                }
                riff = Some(Riff { start, end, passes });
            }
            _ => {
                return Err(
                    "expected [difficulty] [--loop START END [PASSES]] [--speed 50..100] [--theme NAME] [--record FILE.cast] [--json]"
                        .into(),
                );
            }
        }
    }
    Ok(ParsedPlayArgs { level, riff, opts })
}

#[derive(Debug, PartialEq)]
struct ParsedTabArgs<'a> {
    part: Option<Instrument>,
    level: Option<&'a str>,
    range: Option<(f64, f64)>,
}

fn parse_tab_args(args: &[String]) -> Result<ParsedTabArgs<'_>, String> {
    let mut i = 0;
    let part = args.get(i).and_then(|s| Instrument::from_cli(s));
    if part.is_some() {
        i += 1;
    }
    let level = if args
        .get(i)
        .is_some_and(|s| DIFFICULTIES.iter().any(|d| d.eq_ignore_ascii_case(s)))
    {
        let lvl = args[i].as_str();
        i += 1;
        Some(lvl)
    } else {
        None
    };
    let rest = &args[i..];
    let range = match rest {
        [] => None,
        [start, end] => {
            let s = parse_seconds(start)?;
            let e = parse_seconds(end)?;
            if e <= s {
                return Err("tab end must be after start".into());
            }
            Some((s, e))
        }
        _ => {
            return Err("Usage: fretline tab <song-folder> [part] [difficulty] [START END]".into());
        }
    };
    Ok(ParsedTabArgs { part, level, range })
}

const HELP: &str = "\
fretline — Linux terminal five-fret rhythm game

Usage:
  fretline browse [library-folder|server-url]
  fretline play <song-folder> [lead|bass|rhythm|coop] [difficulty] [--loop START END [PASSES]] [--speed 50..100] [--theme NAME] [--record FILE.cast] [--json]
  fretline preview <song-folder> [lead|bass|rhythm|coop] [difficulty] [--loop START END [PASSES]] [--speed 50..100] [--theme NAME] [--record FILE.cast]
  fretline inspect [--json] <song-folder>
  fretline tab <song-folder> [lead|bass|rhythm|coop] [difficulty] [START END]
  fretline calibrate
  fretline server [server-url|off]
  fretline attach --player 2 [--play] [--addr HOST:PORT]
  fretline --version | -V
  fretline --help | -h

Themes:
  default, crt, amber, synthwave, stealth

Environment variables:
  FRETLINE_KEYBOARD_ONLY=1    Skip guitar discovery and mapping
  FRETLINE_JOYSTICK=PATH      Explicit /dev/input/jsN controller device
  FRETLINE_REMAP=1            Replace saved controller bindings on launch
  FRETLINE_SCROLL=8..30       Highway scroll speed in rows/sec (default: 20)
  FRETLINE_FPS=15..120        Target redraw rate (default: 60)
  FRETLINE_OFFSET_MS=MS       Override saved audio offset (-2000..2000)
  FRETLINE_THEME=NAME         Override saved theme (default/crt/amber/synthwave/stealth)
  FRETLINE_ATTACH_ADDR=H:P    Also accept TCP P2 display connections (for SSH/LAN)
  NO_COLOR=1                  Disable terminal lane colors";

fn parse_attach_args(rest: &[String]) -> Result<(Option<&str>, bool), String> {
    let usage = "Usage: fretline attach --player 2 [--play] [--addr HOST:PORT]";
    if rest.first().map(String::as_str) != Some("2") {
        return Err(usage.into());
    }
    let mut addr = None;
    let mut play = false;
    let mut i = 1;
    while i < rest.len() {
        match rest[i].as_str() {
            "--play" => {
                play = true;
                i += 1;
            }
            "--addr" => {
                let value = rest.get(i + 1).ok_or(usage)?;
                if addr.replace(value.as_str()).is_some() {
                    return Err(usage.into());
                }
                i += 2;
            }
            _ => return Err(usage.into()),
        }
    }
    Ok((addr, play))
}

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
        (Some(cmd), Some(flag)) if cmd == "attach" && flag == "--player" => {
            let rest: Vec<_> = args.map(|s| s.to_string_lossy().into_owned()).collect();
            parse_attach_args(&rest).and_then(|(addr, play)| attach::run(addr, play))
        }
        (Some(cmd), dir) if cmd == "browse" && args.len() == 0 => {
            browser::run(dir.as_deref().map(Path::new))
        }
        (Some(cmd), Some(first)) if cmd == "inspect" => {
            let second = args.next();
            if args.len() != 0 {
                Err("Usage: fretline inspect [--json] <song-folder>".into())
            } else if first == "--json" {
                match second {
                    Some(dir) => inspect(Path::new(&dir), true),
                    None => Err("Usage: fretline inspect [--json] <song-folder>".into()),
                }
            } else if second.as_deref() == Some(std::ffi::OsStr::new("--json")) {
                inspect(Path::new(&first), true)
            } else if second.is_none() {
                inspect(Path::new(&first), false)
            } else {
                Err("Usage: fretline inspect [--json] <song-folder>".into())
            }
        }
        (Some(cmd), Some(dir)) if cmd == "tab" => {
            let opts: Vec<_> = args.map(|s| s.to_string_lossy().into_owned()).collect();
            parse_tab_args(&opts).and_then(|parsed| {
                tab::run(Path::new(&dir), parsed.part, parsed.level, parsed.range)
            })
        }
        (Some(cmd), Some(dir)) if cmd == "preview" || cmd == "play" => {
            let opts: Vec<_> = args.map(|s| s.to_string_lossy().into_owned()).collect();
            let part = opts.first().and_then(|s| Instrument::from_cli(s));
            parse_play_args(&opts[usize::from(part.is_some())..]).and_then(|parsed| {
                session::run(
                    Path::new(&dir),
                    cmd == "play",
                    part,
                    parsed.level,
                    parsed.riff,
                    parsed.opts,
                )
            })
        }
        _ => {
            eprintln!(
                "Usage: fretline <browse|play|preview|inspect|tab|calibrate|server|attach> ..."
            );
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
    fn parses_play_loop_theme_record_and_json_options() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        let empty = s(&[]);
        let p = parse_play_args(&empty).unwrap();
        assert_eq!(
            (p.level, p.riff, p.opts.theme, p.opts.json),
            (None, None, None, false)
        );

        let full = s(&[
            "hard",
            "--loop",
            "10",
            "20",
            "--speed",
            "75%",
            "--theme",
            "synthwave",
            "--record",
            "demo.cast",
            "--json",
        ]);
        let p = parse_play_args(&full).unwrap();
        assert_eq!(p.level, Some("hard"));
        assert_eq!(
            p.riff,
            Some(Riff {
                start: 10.0,
                end: 20.0,
                passes: 3
            })
        );
        assert_eq!(p.opts.speed, Some(75));
        assert_eq!(p.opts.theme, Some(Theme::Synthwave));
        assert_eq!(p.opts.record, Some(PathBuf::from("demo.cast")));
        assert!(p.opts.json);

        let one_pass = s(&["--loop", "5.5", "12", "1"]);
        let p = parse_play_args(&one_pass).unwrap();
        assert_eq!(
            p.riff,
            Some(Riff {
                start: 5.5,
                end: 12.0,
                passes: 1
            })
        );
        assert!(parse_play_args(&s(&["--loop", "20", "10"])).is_err());
        assert!(parse_play_args(&s(&["--loop", "10", "20", "0"])).is_err());
        assert!(parse_play_args(&s(&["--loop", "-1", "5"])).is_err());
        assert!(parse_play_args(&s(&["--speed", "40"])).is_err());
        assert!(parse_play_args(&s(&["--speed", "110"])).is_err());
        assert!(parse_play_args(&s(&["--theme", "unknown"])).is_err());
        assert!(parse_play_args(&s(&["--bad"])).is_err());
    }

    #[test]
    fn parses_attach_arguments() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        assert_eq!(parse_attach_args(&s(&["2"])).unwrap(), (None, false));
        assert_eq!(
            parse_attach_args(&s(&["2", "--play"])).unwrap(),
            (None, true)
        );
        assert_eq!(
            parse_attach_args(&s(&["2", "--addr", "127.0.0.1:9999", "--play"])).unwrap(),
            (Some("127.0.0.1:9999"), true)
        );
        assert_eq!(
            parse_attach_args(&s(&["2", "--play", "--addr", "10.0.0.2:7777"])).unwrap(),
            (Some("10.0.0.2:7777"), true)
        );
        assert!(parse_attach_args(&s(&["1"])).is_err());
        assert!(parse_attach_args(&s(&["2", "--addr"])).is_err());
    }

    #[test]
    fn parses_tab_arguments() {
        let s = |v: &[&str]| v.iter().map(|x| (*x).to_string()).collect::<Vec<_>>();
        let a = s(&[]);
        assert_eq!(
            parse_tab_args(&a).unwrap(),
            ParsedTabArgs {
                part: None,
                level: None,
                range: None
            }
        );
        let b = s(&["bass", "hard", "20", "30"]);
        assert_eq!(
            parse_tab_args(&b).unwrap(),
            ParsedTabArgs {
                part: Some(Instrument::Bass),
                level: Some("hard"),
                range: Some((20.0, 30.0))
            }
        );
        let c = s(&["10", "25"]);
        assert_eq!(
            parse_tab_args(&c).unwrap(),
            ParsedTabArgs {
                part: None,
                level: None,
                range: Some((10.0, 25.0))
            }
        );
        assert!(parse_tab_args(&s(&["30", "20"])).is_err());
    }
}

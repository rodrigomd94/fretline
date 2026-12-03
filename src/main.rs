mod attach;
mod audio;
mod browser;
mod calibrate;
mod game;
mod guitar;
mod input;
mod instrument;
mod midi;
mod preview;
mod results;
mod settings;

use std::{collections::BTreeMap, env, fs, io, path::Path, process::ExitCode};

use instrument::{DIFFICULTIES, Instrument, Parts};

fn config_dir() -> Option<std::path::PathBuf> {
    use std::path::PathBuf;
    env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .map(|p| p.join("fretline"))
}

#[derive(Default)]
struct Metadata {
    name: Option<String>,
    artist: Option<String>,
}

impl Metadata {
    fn field(&mut self, key: &str, value: &str) {
        let value = value.trim_matches('"');
        if !value.is_empty() {
            if key.eq_ignore_ascii_case("name") {
                self.name = Some(value.into());
            } else if key.eq_ignore_ascii_case("artist") {
                self.artist = Some(value.into());
            }
        }
    }
}

// Both formats use [sections] and key = value; chart braces are not fields.
fn fields(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut section = "";
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(move |line| {
            let line = line.trim();
            if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = header;
                return None;
            }
            let (key, value) = line.split_once('=')?;
            Some((section, key.trim(), value.trim()))
        })
}

// One lane mask per tick, so a chord is one hit for both inspection and display.
#[derive(Default)]
struct Gem {
    mask: u8,
    lengths: [u64; 8],
    forced: bool,
    forced_hopo: Option<bool>,
    tap: bool,
    star: Option<(u64, bool)>, // phrase start tick, final head
}
type Track = BTreeMap<u64, Gem>;

fn mark_star(track: &mut Track, start: u64, end: u64) {
    if start >= end {
        return;
    }
    let Some((&last, _)) = track.range(start..end).next_back() else {
        return;
    };
    for (&tick, gem) in track.range_mut(start..end) {
        gem.star = Some((start, tick == last));
    }
}

fn chart_summary(text: &str) -> (Metadata, Parts) {
    let mut meta = Metadata::default();
    let mut hits = Parts::new();
    let mut phrases = Vec::new();
    for (section, key, value) in fields(text) {
        if section == "Song" {
            meta.field(key, value);
        } else if let Some((part, i)) = instrument::chart_section(section) {
            let mut event = value.split_whitespace();
            // Frets 0–4 and open notes (7) are playable; forced/tap markers aren't.
            let ty = event.next();
            if ty == Some("S")
                && event.next() == Some("2")
                && let Ok(t) = key.parse::<u64>()
                && let Some(len) = event.next().and_then(|v| v.parse().ok())
            {
                phrases.push((part, i, t, t.saturating_add(len)));
            }
            if ty == Some("N")
                && let Some(lane @ 0..=7) = event.next().and_then(|s| s.parse::<u8>().ok())
                && let Ok(tick) = key.parse()
                && let Some(length) = event.next().and_then(|s| s.parse().ok())
            {
                let gem = hits.entry(part).or_default()[i].entry(tick).or_default();
                match lane {
                    5 => gem.forced = true,
                    6 => gem.tap = true,
                    _ => {
                        gem.mask |= 1 << lane;
                        gem.lengths[lane as usize] = length;
                    }
                }
            }
        }
    }
    for track in hits.values_mut().flatten() {
        track.retain(|_, gem| gem.mask != 0);
    }
    hits.retain(|_, levels| levels.iter().any(|t| !t.is_empty()));
    for (part, i, start, end) in phrases {
        if let Some(levels) = hits.get_mut(&part) {
            mark_star(&mut levels[i], start, end);
        }
    }
    (meta, hits)
}

struct Timing {
    resolution: u32,
    offset: f64,
    // Seconds per quarter note at each tempo change; always starts at tick 0.
    tempos: BTreeMap<u64, f64>,
}

struct Chart {
    meta: Metadata,
    tracks: Parts,
    timing: Timing,
}

fn load_chart(dir: &Path) -> Result<Chart, String> {
    if dir.join("notes.chart").is_file() {
        let text =
            fs::read_to_string(dir.join("notes.chart")).map_err(|e| format!("notes.chart: {e}"))?;
        let (meta, tracks) = chart_summary(&text);
        Ok(Chart {
            meta,
            tracks,
            timing: preview::chart_timing(&text)?,
        })
    } else {
        let bytes = fs::read(dir.join("notes.mid")).map_err(|e| format!("notes.mid: {e}"))?;
        midi::parse(&bytes)
    }
}

fn inspect(dir: &Path) -> Result<(), String> {
    let Chart {
        mut meta,
        tracks: hits,
        ..
    } = load_chart(dir)?;
    let ini = dir.join("song.ini");
    match fs::read_to_string(&ini) {
        Ok(text) => {
            for (section, key, value) in fields(&text) {
                if section.eq_ignore_ascii_case("song") {
                    meta.field(key, value);
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(format!("{}: {e}", ini.display())),
    }
    let mut audio = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| e.to_string())? {
        let path = entry.map_err(|e| e.to_string())?.path();
        if path.is_file()
            && let Some(ext) = path.extension().and_then(|s| s.to_str())
            && ["ogg", "opus", "mp3", "wav", "flac"]
                .iter()
                .any(|s| ext.eq_ignore_ascii_case(s))
        {
            audio.push(path.file_name().unwrap().to_string_lossy().into_owned());
        }
    }
    audio.sort();
    println!("Title: {}", meta.name.as_deref().unwrap_or("(unknown)"));
    println!("Artist: {}", meta.artist.as_deref().unwrap_or("(unknown)"));
    if hits.is_empty() {
        println!("No supported five-fret parts found");
    }
    for (part, levels) in hits {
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

#[derive(Clone, Copy)]
struct Riff {
    start: f64,
    end: f64,
    passes: u32,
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

fn main() -> ExitCode {
    let mut args = env::args_os().skip(1);
    let result = match (args.next(), args.next()) {
        (Some(cmd), None) if cmd == "--version" => {
            println!("fretline {}", env!("CARGO_PKG_VERSION"));
            Ok(())
        }
        (Some(cmd), None) if cmd == "calibrate" => calibrate::run(),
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
                preview::run(Path::new(&dir), cmd == "play", part, level, riff)
            })
        }
        _ => {
            eprintln!(
                "Usage: fretline calibrate | fretline browse [library-folder] | fretline attach --player 2 | fretline inspect <song-folder> | fretline <preview|play> <song-folder> [lead|bass|rhythm|coop] [difficulty] [--loop START END [PASSES]]"
            );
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
    fn counts_chords_once_and_keeps_only_playable_parts_and_levels() {
        let (meta, hits) = chart_summary(
            "\u{feff}[Song]\r\n{\r\n Name = \"Example\"\r\n}\r\n\
             [ExpertSingle]\n0 = N 1 0\n0 = N 4 0\n10 = N 5 0\n12 = N 6 0\n\
             20 = N 7 100\n0 = S 2 10\n[HardDoubleBass]\n0 = N 0 0\n\
             [ExpertDoubleBass]\n10 = N 6 0\n[MediumDoubleRhythm]\n3 = N 2 9\n\
             [EasyDoubleGuitar]\n0 = N 0 0\n[ExpertDrums]\n0 = N 3 0",
        );
        assert_eq!(meta.name.as_deref(), Some("Example"));
        assert_eq!(
            hits[&Instrument::Lead].each_ref().map(Track::len),
            [0, 0, 0, 2]
        );
        assert_eq!(
            hits[&Instrument::Bass].each_ref().map(Track::len),
            [0, 0, 1, 0]
        );
        assert_eq!(hits[&Instrument::Bass][2][&0].star, None);
        assert_eq!(hits[&Instrument::Rhythm][1][&3].lengths[2], 9);
        assert_eq!(hits[&Instrument::Coop][0].len(), 1);
    }
}

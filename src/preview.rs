use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, IsTerminal, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::{
    DIFFICULTIES, Timing, Track, fields,
    game::{Game, Kind, Note},
    input::Inputs,
};

// BPM values are stored in thousandths; convert once, not once per frame.
pub(crate) fn chart_timing(chart: &str) -> Result<Timing, String> {
    let mut resolution = None;
    let mut offset = 0.;
    let mut changes = BTreeMap::from([(0_u64, 120_000_u32)]);
    for (section, key, value) in fields(chart) {
        match (section, key) {
            ("Song", "Resolution") => resolution = value.parse::<u32>().ok(),
            ("Song", "Offset") => {
                offset = value
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or("invalid chart offset")?;
            }
            ("SyncTrack", _) => {
                let mut words = value.split_whitespace();
                if words.next() == Some("B") {
                    let bpm = words
                        .next()
                        .and_then(|s| s.parse::<u32>().ok())
                        .filter(|n| *n > 0)
                        .ok_or("invalid chart tempo")?;
                    changes.insert(key.parse().map_err(|_| "invalid tempo tick")?, bpm);
                }
            }
            _ => {}
        }
    }
    let resolution = resolution
        .filter(|r| *r > 0)
        .ok_or("missing or invalid chart resolution")?;
    Ok(Timing {
        resolution,
        offset,
        tempos: changes
            .into_iter()
            .map(|(t, bpm)| (t, 60_000. / f64::from(bpm)))
            .collect(),
    })
}

pub(crate) fn timeline(timing: &Timing, track: &Track) -> Vec<Note> {
    let resolution = timing.resolution;
    let mut tempos = Vec::new();
    let (mut start, mut seconds, mut step) = (0, timing.offset, 0.);
    for (&t, &quarter) in &timing.tempos {
        seconds += (t - start) as f64 * step;
        start = t;
        step = quarter / f64::from(resolution);
        tempos.push((t, seconds, step));
    }
    let time = |tick| {
        let (t, s, step) = tempos[tempos.partition_point(|&(t, _, _)| t <= tick) - 1];
        s + (tick - t) as f64 * step
    };
    let mut previous = None;
    let mut latest = f64::NEG_INFINITY;
    track
        .iter()
        .map(|(&tick, gem)| {
            let at = time(tick);
            let natural = gem.mask.is_power_of_two()
                && previous.is_some_and(|(prev, mask)| {
                    gem.mask != mask && tick - prev <= u64::from(resolution) / 3
                });
            previous = Some((tick, gem.mask));
            let kind = if gem.tap {
                Kind::Tap
            } else if gem.forced_hopo.unwrap_or(gem.forced ^ natural) {
                Kind::Hopo
            } else {
                Kind::Strum
            };
            let ends = gem
                .lengths
                .map(|n| (n > 0).then(|| time(tick.saturating_add(n))));
            latest = ends
                .iter()
                .flatten()
                .copied()
                .fold(latest.max(at), f64::max);
            Note {
                at,
                mask: gem.mask,
                kind,
                ends,
                visible_until: latest,
            }
        })
        .collect()
}

const ROWS: usize = 14;
const DEFAULT_ROWS_PER_SECOND: u8 = 20;

fn calibrated_timeline(mut timing: Timing, track: &Track) -> Result<Vec<Note>, String> {
    timing.offset += f64::from(crate::calibrate::offset_ms()?) / 1000.;
    Ok(timeline(&timing, track))
}

fn scroll_rate() -> Result<u8, String> {
    match std::env::var("FRETLINE_SCROLL") {
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_ROWS_PER_SECOND),
        value => value
            .ok()
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|n| (8..=30).contains(n))
            .ok_or_else(|| "FRETLINE_SCROLL must be 8–30 rows per second (default 20)".into()),
    }
}

fn feedback_rail(out: &mut impl Write, game: &Game, now: f64, color: bool) -> io::Result<()> {
    use crate::game::Judgment::*;
    let Some(p) = game.pulse(now) else {
        return writeln!(out, "     ────────────────────\x1b[K");
    };
    let hit = matches!(p.judgment, Hit(_));
    if color {
        write!(out, "{}", if hit { "\x1b[1;92m" } else { "\x1b[1;91m" })?;
    }
    write!(out, "     ")?;
    for lane in 0..5 {
        let active = p.lanes & ((1 << lane) | 128) != 0;
        write!(
            out,
            "{}",
            match (active, hit) {
                (true, true) => " +  ",
                (true, false) => " x  ",
                _ => " ─  ",
            }
        )?;
    }
    match p.judgment {
        Hit(ms) if ms.abs() <= 25 => write!(out, "HIT  ON TIME")?,
        Hit(ms) => write!(
            out,
            "HIT  {} ms {}",
            ms.abs(),
            if ms < 0 { "EARLY" } else { "LATE" }
        )?,
        Miss => write!(out, "MISS")?,
        OutsideWindow(ms) => write!(
            out,
            "{} ms TOO {}",
            ms.abs(),
            if ms < 0 { "EARLY" } else { "LATE" }
        )?,
        WrongFrets(held) if game.practice => write!(
            out,
            "Expected {} · held {}",
            fret_names(p.lanes),
            fret_names(held)
        )?,
        WrongFrets(_) => write!(out, "WRONG FRETS")?,
        ExtraStrum => write!(out, "EXTRA STRUM")?,
        Dropped => write!(out, "HOLD DROPPED")?,
    }
    if color {
        write!(out, "\x1b[0m")?;
    }
    writeln!(out, "\x1b[K")
}

fn fret_names(mask: u8) -> String {
    if mask == 0 || mask == 128 {
        return "open".into();
    }
    ["green", "red", "yellow", "blue", "orange"]
        .into_iter()
        .enumerate()
        .filter_map(|(i, name)| (mask & (1 << i) != 0).then_some(name))
        .collect::<Vec<_>>()
        .join("+")
}

fn frame(
    out: &mut impl Write,
    notes: &[Note],
    now: f64,
    difficulty: &str,
    player: Option<(&Game, u8, &str, u8)>,
    view: HighwayView,
) -> io::Result<()> {
    let HighwayView {
        color,
        rows_per_second,
        columns,
        height,
    } = view;
    // The board itself is 22 cells wide and begins after the four-cell target arrow.
    let pad = (columns.saturating_sub(22) / 2).saturating_sub(4);
    let side = player.is_some() && columns >= 76;
    let reserved = if player.is_none() {
        5
    } else if side {
        7
    } else {
        9
    };
    let count = if height == 0 {
        ROWS
    } else {
        height.saturating_sub(reserved).max(1)
    };
    let seconds_per_row = 1. / f64::from(rows_per_second);
    let mut rows = vec![(0u8, Kind::Strum); count];
    let mut tails = vec![0u8; count];
    let mut live = vec![0u8; count];
    let mut bent = vec![0u8; count];
    let first = notes.partition_point(|n| n.visible_until < now - seconds_per_row / 2.);
    let mut next_free = 0;
    for (index, n) in notes.iter().enumerate().skip(first) {
        let mut row = ((n.at - now) / seconds_per_row).round() as isize;
        // Distinct ticks need distinct rows, even when rounding puts two in
        // the same cell. A simultaneous chord is already one Note.
        if row >= 0 {
            row = row.max(next_free);
            next_free = row + 1;
        }
        if row >= count as isize {
            break;
        }
        if row >= 0 {
            rows[row as usize] = (n.mask, n.kind);
        }
        for (lane, end) in n.ends.iter().enumerate() {
            if let Some(end) = end {
                let good = !player.is_some_and(|(g, _, _, _)| g.dead_tail(index, lane));
                for (i, tail) in tails.iter_mut().enumerate().skip((row + 1).max(0) as usize) {
                    if now + i as f64 * seconds_per_row > *end {
                        break;
                    }
                    *tail |= 1 << lane;
                    if good {
                        live[i] |= 1 << lane;
                        if n.at <= now
                            && player.is_some_and(|(g, _, _, w)| w > 10 && g.holding(index, lane))
                        {
                            bent[i] |= 1 << lane;
                        }
                    }
                }
            }
        }
    }
    let mode = if player.is_some() { "PLAY" } else { "PREVIEW" };
    writeln!(
        out,
        "\x1b[HFRETLINE  /  {mode}  /  {difficulty}   {now:7.2}s\x1b[K"
    )?;
    writeln!(out, "{:pad$}    ╭─G───R───Y───B───O──╮\x1b[K", "")?;
    let held = player.map_or(0, |(_, held, _, _)| held);
    for (i, (mask, kind)) in rows.into_iter().enumerate().rev() {
        if let Some((game, _, _, _)) = player.filter(|_| side) {
            score_panel_row(out, game, count - 1 - i, pad, color)?;
        } else {
            write!(out, "{:pad$}", "")?;
        }
        write!(out, "{}", if i == 0 { " ==▶ " } else { "    │" })?;
        if mask & 128 != 0 {
            if color {
                write!(out, "\x1b[1;95m")?;
            }
            write!(
                out,
                "{}",
                match kind {
                    Kind::Strum => "━━━━━━━━━━━━━━━━━━━━",
                    Kind::Hopo => "━━━━━━━━━◀▶━━━━━━━━━",
                    Kind::Tap => "━━━━━━━━━✦✦━━━━━━━━━",
                }
            )?;
            if color {
                write!(out, "\x1b[0m")?;
            }
        } else {
            for (lane, (label, ink)) in [
                ('G', "92"),
                ('R', "91"),
                ('Y', "93"),
                ('B', "94"),
                ('O', "38;5;208"),
            ]
            .iter()
            .enumerate()
            {
                let bit = 1 << lane;
                if i != 0 && (mask | tails[i]) & (bit | 128) == 0 {
                    write!(out, "    ")?;
                    continue;
                }
                if color {
                    if mask & bit != 0 {
                        write!(out, "\x1b[1;{ink}m")?;
                    } else if tails[i] & (bit | 128) != 0 && live[i] & (bit | 128) == 0 {
                        write!(out, "\x1b[90m")?;
                    } else if tails[i] & 128 != 0 {
                        write!(out, "\x1b[95m")?;
                    } else if tails[i] & (bit | 128) != 0 || i == 0 {
                        write!(out, "\x1b[{ink}m")?;
                    } else {
                        write!(out, "\x1b[2m")?;
                    }
                }
                if mask & bit != 0 {
                    match kind {
                        Kind::Strum => write!(out, "▄▄▄ ")?,
                        Kind::Hopo => write!(out, "◀◆▶ ")?,
                        Kind::Tap => write!(out, "✦✦✦ ")?,
                    }
                } else if tails[i] & (bit | 128) != 0 {
                    write!(
                        out,
                        "{}",
                        if live[i] & (bit | 128) == 0 {
                            " ┆  "
                        } else if bent[i] & (bit | 128) != 0 {
                            if i % 2 == 0 { " ╱  " } else { " ╲  " }
                        } else {
                            " ┃  "
                        }
                    )?;
                } else if i == 0 && held & bit != 0 {
                    write!(out, "({label}) ")?;
                } else {
                    write!(out, "[_] ")?;
                }
                if color {
                    write!(out, "\x1b[0m")?;
                }
            }
        }
        if i == 0 {
            write!(out, "◀ HIT LINE")?;
        } else {
            write!(out, "│")?;
        }
        writeln!(out, "\x1b[K")?;
    }
    if let Some((g, _, hint, whammy)) = player {
        write!(out, "{:pad$}", "")?;
        feedback_rail(out, g, now, color)?;
        if !side {
            writeln!(
                out,
                "SCORE {:>7}   ×{}   COMBO {}   BEST {}\x1b[K",
                g.score,
                g.multiplier(),
                g.streak,
                g.best_combo
            )?;
        }
        if whammy > 4 {
            writeln!(out, "Whammy {whammy:3}%  {hint}\x1b[K")?;
        } else {
            writeln!(out, "{hint}\x1b[K")?;
        }
        if !side {
            writeln!(
                out,
                "Hits {}   Misses {}   Holds {} / {} dropped\x1b[K",
                g.hits, g.misses, g.completed, g.dropped
            )?;
        }
        writeln!(out, "{}\x1b[K", g.strums)?;
    } else {
        writeln!(out, "Watch only. Use 'play' for guitar input.\x1b[K")?;
    }
    write!(
        out,
        "▄▄▄ strum   ◀◆▶ hammer/pull   ✦✦✦ tap   ┃ hold\x1b[K\n{}Ctrl+C: quit\x1b[K",
        if player.is_some() {
            "Start/P/Esc: pause   "
        } else {
            ""
        }
    )?;
    write!(out, "\x1b[J")?;
    out.flush()
}

#[derive(Clone, Copy)]
struct HighwayView {
    color: bool,
    rows_per_second: u8,
    columns: usize,
    height: usize,
}

// A fixed-width instrument panel, separated from the highway by a gutter.
fn score_panel_row(
    out: &mut impl Write,
    g: &Game,
    row: usize,
    pad: usize,
    color: bool,
) -> io::Result<()> {
    let text = match row {
        1 => "╭─ SCORE ─────────╮".to_owned(),
        2 => format!("│ {:>15} │", g.score),
        3 => "├─────────────────┤".into(),
        4 => format!("│ ×{}    {:>4} combo │", g.multiplier(), g.streak),
        5 => {
            let fill = if g.multiplier() == 4 {
                10
            } else {
                g.streak % 10
            };
            format!("│   {}{}    │", "━".repeat(fill), "┄".repeat(10 - fill))
        }
        6 => format!("│ Best {:>10}  │", g.best_combo),
        7 => "╰─────────────────╯".into(),
        9 => format!("  Hits     {}", g.hits),
        10 => format!("  Misses   {}", g.misses),
        11 => format!("  Held     {}", g.completed),
        12 => format!("  Dropped  {}", g.dropped),
        _ => String::new(),
    };
    let gutter = pad.saturating_sub(20);
    let width = pad - gutter;
    write!(out, "{:gutter$}", "")?;
    if color && matches!(row, 2 | 4 | 5) {
        write!(out, "\x1b[1;96m")?;
    }
    write!(out, "{text:<width$.width$}")?;
    if color && matches!(row, 2 | 4 | 5) {
        write!(out, "\x1b[0m")?;
    }
    Ok(())
}

fn audio_clock(record: &str) -> Option<f64> {
    let mut fields = record.split_whitespace();
    let time = fields.next()?.parse::<f64>().ok()?;
    (fields.next()? == "M-A:" && time.is_finite()).then_some(time)
}

type ClockRx = std::sync::mpsc::Receiver<(f64, Instant)>;
pub(crate) fn clock_reader(
    pipe: std::process::ChildStderr,
    offset: f64,
) -> (ClockRx, std::thread::JoinHandle<io::Result<String>>) {
    let (tx, rx) = std::sync::mpsc::channel();
    let reader = std::thread::spawn(move || {
        let mut stderr = BufReader::new(pipe);
        let mut diagnostic = String::new();
        let mut record = Vec::new();
        loop {
            record.clear();
            if stderr.read_until(b'\r', &mut record)? == 0 {
                break;
            }
            for line in String::from_utf8_lossy(&record).lines() {
                if let Some(now) = audio_clock(line) {
                    if tx.send((now + offset, Instant::now())).is_err() {
                        return Ok(diagnostic);
                    }
                } else if !line.contains("aq=") && !line.trim().is_empty() {
                    diagnostic = line.trim().to_owned();
                }
            }
        }
        Ok(diagnostic)
    });
    (rx, reader)
}

pub(crate) fn clock_at((sample, anchor): (f64, Instant), when: Instant) -> f64 {
    sample + when.saturating_duration_since(anchor).as_secs_f64()
        - anchor.saturating_duration_since(when).as_secs_f64()
}

pub fn run(
    dir: &Path,
    playable: bool,
    level: Option<&str>,
    riff: Option<crate::Riff>,
) -> Result<(), String> {
    let crate::Chart { tracks, timing, .. } = crate::load_chart(dir)?;
    let available: Vec<_> = DIFFICULTIES
        .iter()
        .zip(&tracks)
        .filter(|(_, t)| !t.is_empty())
        .map(|(s, t)| (s.trim_end_matches("Single"), t))
        .collect();
    let default = available.last().ok_or("no five-fret lead guitar track")?;
    let &(difficulty, track) = match level {
        None if playable && available.len() == 1 => {
            eprintln!("Only {} guitar is charted for this song.", default.0);
            default
        }
        None if playable && io::stdin().is_terminal() => {
            eprintln!("Choose guitar difficulty:");
            for (i, (name, track)) in available.iter().enumerate() {
                eprintln!("  {}. {name} ({} notes)", i + 1, track.len());
            }
            loop {
                eprint!("Type a number or name [Enter: {}]: ", default.0);
                io::stderr().flush().map_err(|e| e.to_string())?;
                let mut input = String::new();
                if io::stdin()
                    .read_line(&mut input)
                    .map_err(|e| e.to_string())?
                    == 0
                {
                    return Err("difficulty selection cancelled".into());
                }
                let input = input.trim();
                if input.is_empty() {
                    break default;
                }
                if let Some((_, choice)) = available.iter().enumerate().find(|(i, (name, _))| {
                    name.eq_ignore_ascii_case(input) || input.parse::<usize>() == Ok(i + 1)
                }) {
                    break choice;
                }
                eprintln!("Choose a listed difficulty.");
            }
        }
        None => default,
        Some(s) => available
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(s))
            .ok_or_else(|| {
                format!(
                    "difficulty {s:?} unavailable. Available: {}",
                    available
                        .iter()
                        .map(|(n, _)| *n)
                        .collect::<Vec<_>>()
                        .join(", ")
                )
            })?,
    };
    let mut notes = calibrated_timeline(timing, track)?;
    if let Some(r) = riff {
        notes.retain(|n| (r.start..r.end).contains(&n.at));
        if notes.is_empty() {
            return Err("no note heads in that loop on this difficulty".into());
        }
        for n in &mut notes {
            for end in n.ends.iter_mut().flatten() {
                *end = end.min(r.end);
            }
        }
    }
    let audio = crate::audio::SongAudio::discover(dir)?;
    let mut guitar = playable
        .then(Inputs::connect)
        .transpose()
        .map_err(|e| e.to_string())?;
    for pass in 1..=riff.map_or(1, |r| r.passes) {
        let heading = riff.map_or_else(
            || difficulty.to_owned(),
            |r| format!("{difficulty}   LOOP {pass}/{}", r.passes),
        );
        if play_pass(&audio, &notes, &heading, guitar.as_mut(), riff, false)?.is_none() {
            break;
        }
    }
    Ok(())
}

pub struct ResultCard {
    pub points: u64,
    pub best: usize,
}

pub fn play_selected(
    dir: &Path,
    level: usize,
    guitar: &mut Inputs,
) -> Result<Option<ResultCard>, String> {
    let crate::Chart { tracks, timing, .. } = crate::load_chart(dir)?;
    if tracks[level].is_empty() {
        return Err("Selected guitar track is empty".into());
    }
    let notes = calibrated_timeline(timing, &tracks[level])?;
    let audio = crate::audio::SongAudio::discover(dir)?;
    play_pass(
        &audio,
        &notes,
        DIFFICULTIES[level].trim_end_matches("Single"),
        Some(guitar),
        None,
        true,
    )
}

enum Stop {
    Finished,
    Paused(f64),
    Quit,
}

struct Segment<'a> {
    notes: &'a [Note],
    heading: &'a str,
    start: f64,
    end: Option<f64>,
}

fn play_pass(
    audio: &crate::audio::SongAudio,
    notes: &[Note],
    heading: &str,
    mut guitar: Option<&mut Inputs>,
    riff: Option<crate::Riff>,
    library: bool,
) -> Result<Option<ResultCard>, String> {
    let begin = riff.map_or(0., |r| r.start);
    let end = riff.map(|r| r.end);
    let mut song_at = begin;
    let mut game = Game::default();
    game.practice = riff.is_some();
    if let Some(g) = &mut guitar {
        g.clear_keys();
    }
    let mut practice: Option<Drill> = None;
    loop {
        let result = if let Some(d) = &mut practice {
            let label = format!("{heading}   PRACTICE {}/3", d.pass);
            segment(
                audio,
                Segment {
                    notes: &d.notes,
                    heading: &label,
                    start: d.at,
                    end: Some(d.end),
                },
                guitar.as_deref_mut(),
                &mut d.game,
            )?
        } else {
            segment(
                audio,
                Segment {
                    notes,
                    heading,
                    start: song_at,
                    end,
                },
                guitar.as_deref_mut(),
                &mut game,
            )?
        };
        match result {
            Stop::Quit => return Ok(None),
            Stop::Finished => {
                if let Some(d) = &mut practice {
                    if d.pass < 3 {
                        d.pass += 1;
                        d.restart();
                    } else {
                        practice = None;
                    }
                    if let Some(g) = &mut guitar {
                        g.clear_keys();
                    }
                } else {
                    return Ok(Some(ResultCard {
                        points: game.score,
                        best: game.best_combo,
                    }));
                }
            }
            Stop::Paused(now) => {
                if let Some(d) = &mut practice {
                    d.at = now;
                } else {
                    song_at = now;
                }
                let input = guitar.as_deref_mut().expect("pause requires player input");
                let start = (song_at - 10.).max(begin);
                let left = notes.partition_point(|n| n.at < start);
                let right = notes.partition_point(|n| n.at < song_at);
                let choice = pause_menu(input, now, practice.is_some(), left < right, library)?;
                match choice {
                    Choice::Resume => {}
                    Choice::Retry => practice.as_mut().unwrap().restart(),
                    Choice::Song => practice = None,
                    Choice::Leave => return Ok(None),
                    Choice::Practice => {
                        let mut excerpt = notes[left..right].to_vec();
                        for n in &mut excerpt {
                            for t in n.ends.iter_mut().flatten() {
                                *t = t.min(song_at);
                            }
                        }
                        let mut d = Drill {
                            notes: excerpt,
                            begin: start,
                            end: song_at,
                            at: start,
                            pass: 1,
                            game: Game::default(),
                        };
                        d.restart();
                        practice = Some(d);
                    }
                }
            }
        }
    }
}

struct Drill {
    notes: Vec<Note>,
    begin: f64,
    end: f64,
    at: f64,
    pass: u8,
    game: Game,
}
impl Drill {
    fn restart(&mut self) {
        self.at = self.begin;
        self.game = Game::default();
        self.game.practice = true;
    }
}

#[derive(Clone, Copy)]
enum Choice {
    Resume,
    Practice,
    Retry,
    Song,
    Leave,
}

fn pause_menu(
    input: &mut Inputs,
    now: f64,
    drill: bool,
    has_notes: bool,
    library: bool,
) -> Result<Choice, String> {
    use crossterm::event::KeyCode;
    let mut items = vec![("Resume", Choice::Resume)];
    if drill {
        items.extend([
            ("Retry riff", Choice::Retry),
            ("Return to song", Choice::Song),
        ]);
    } else if has_notes {
        items.push(("Practice the last 10 seconds (3 passes)", Choice::Practice));
    }
    items.push((
        if library {
            "Back to library"
        } else {
            "End session"
        },
        Choice::Leave,
    ));
    let mut idx = 0;
    let mut redraw = true;
    loop {
        if redraw {
            println!("\x1b[2J\x1b[HFRETLINE / PAUSED   {now:.2}s");
            for (i, (name, _)) in items.iter().enumerate() {
                println!("{} {name}", if i == idx { "▶" } else { " " });
            }
            if !drill && !has_notes {
                println!("No notes in the last 10 seconds yet.");
            }
            println!("↑↓/strum: move   Enter/green: choose   Esc/red: resume");
            io::stdout().flush().map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut actions = Vec::new();
        let keys = input
            .events(true, |_, before, held, dir| {
                if let Some(d) = dir {
                    actions.push(if d { KeyCode::Down } else { KeyCode::Up });
                } else if held & !before & 1 != 0 {
                    actions.push(KeyCode::Enter);
                } else if held & !before & 2 != 0 {
                    actions.push(KeyCode::Esc);
                }
            })
            .map_err(|e| e.to_string())?;
        if input.quit {
            return Ok(Choice::Leave);
        }
        for k in actions.into_iter().chain(keys) {
            match k {
                KeyCode::Up => idx = (idx + items.len() - 1) % items.len(),
                KeyCode::Down => idx = (idx + 1) % items.len(),
                KeyCode::Enter => return Ok(items[idx].1),
                KeyCode::Esc | KeyCode::F(2) | KeyCode::Char('p' | 'P') => {
                    return Ok(Choice::Resume);
                }
                _ => continue,
            }
            redraw = true;
        }
        std::thread::sleep(std::time::Duration::from_millis(15));
    }
}

fn segment(
    audio: &crate::audio::SongAudio,
    seg: Segment<'_>,
    mut guitar: Option<&mut Inputs>,
    game: &mut Game,
) -> Result<Stop, String> {
    let Segment {
        notes,
        heading,
        start,
        end,
    } = seg;
    let color = std::env::var_os("NO_COLOR").is_none();
    let rate = scroll_rate()?;
    let fps = crate::settings::fps()?;
    let period = Duration::from_secs_f64(1. / f64::from(fps));
    let mut command = Command::new("ffplay");
    command.args([
        "-hide_banner",
        "-loglevel",
        "warning",
        "-stats",
        "-nodisp",
        "-autoexit",
        "-sync",
        "audio",
        "-protocol_whitelist",
        "file",
    ]);
    let offset = audio.input(&mut command, start, end);
    let mut child = command
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("can't start ffplay (install FFmpeg with ffplay): {e}"))?;
    let (rx, reader) = clock_reader(child.stderr.take().unwrap(), offset);
    let mut drew = false;
    let mut paused = None;
    let display = (|| -> io::Result<()> {
        let mut out = io::BufWriter::new(io::stdout().lock());
        let Ok(mut clock) = rx.recv() else {
            return Ok(());
        };
        loop {
            use std::sync::mpsc::TryRecvError;
            loop {
                match rx.try_recv() {
                    Ok(new) => clock = new,
                    Err(TryRecvError::Empty) => break,
                    Err(TryRecvError::Disconnected) => return Ok(()),
                }
            }
            let tick = Instant::now();
            if tick.duration_since(clock.1) > Duration::from_millis(100) {
                let Ok(new) = rx.recv() else { return Ok(()) };
                clock = new;
                continue;
            }
            let now = clock_at(clock, tick);
            if !drew {
                write!(out, "\x1b[2J")?;
            }
            if let Some(guitar) = &mut guitar {
                let keys = guitar.events(false, |when, _, held, strum| {
                    let at = clock_at(clock, when);
                    if at >= start {
                        game.input(notes, at, held, strum.is_some());
                    }
                })?;
                if guitar.quit {
                    return Ok(());
                }
                game.advance(notes, now);
                if !keys.is_empty() {
                    paused = Some(now.max(start));
                    return Ok(());
                }
            }
            let (columns, height) = crossterm::terminal::size().unwrap_or_default();
            frame(
                &mut out,
                notes,
                now,
                heading,
                guitar
                    .as_ref()
                    .map(|g| (&*game, g.held(), g.hint(), g.whammy())),
                HighwayView {
                    color,
                    rows_per_second: rate,
                    columns: usize::from(columns),
                    height: usize::from(height),
                },
            )?;
            drew = true;
            std::thread::sleep(period.saturating_sub(tick.elapsed()));
        }
    })();
    let quit = guitar.as_ref().is_some_and(|g| g.quit);
    if display.is_err() || quit || paused.is_some() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let diagnostic = reader
        .join()
        .map_err(|_| "audio-clock reader stopped")?
        .map_err(|e| e.to_string())?;
    display.map_err(|e| e.to_string())?;
    if quit {
        return Ok(Stop::Quit);
    }
    if let Some(at) = paused {
        return Ok(Stop::Paused(at));
    }
    if !status.success() || !drew {
        return Err(format!(
            "ffplay ended without usable playback ({status}): {diagnostic}"
        ));
    }
    if guitar.is_some() {
        game.advance(notes, f64::INFINITY);
        println!(
            "Finished: {} points · best combo {} · {} hits, {} misses.\n{}",
            game.score, game.best_combo, game.hits, game.misses, game.strums
        );
    }
    Ok(Stop::Finished)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn open_bar_and_failed_chord_lanes_are_distinct() {
        let mut notes = [
            Note {
                at: 1.,
                mask: 128,
                visible_until: 1.,
                ..Default::default()
            },
            Note {
                at: 2.,
                mask: 3,
                visible_until: 3.,
                ..Default::default()
            },
        ];
        notes[1].ends[0] = Some(3.);
        notes[1].ends[1] = Some(3.);
        let render = |g: &Game, t: f64| {
            let mut out = Vec::new();
            frame(
                &mut out,
                &notes,
                t,
                "Expert",
                Some((g, 0, "", 0)),
                HighwayView {
                    color: true,
                    columns: 0,
                    height: 0,
                    rows_per_second: 20,
                },
            )
            .unwrap();
            String::from_utf8(out).unwrap()
        };
        let mut g = Game::default();
        assert!(render(&g, 1.).contains("\x1b[1;95m━━━━━━━━━━━━━━━━━━━━\x1b[0m"));
        g.input(&notes, 2., 3, true);
        g.input(&notes, 2.1, 1, false);
        assert!(render(&g, 2.2).contains("\x1b[92m ┃  \x1b[0m\x1b[90m ┆  "));
        let mut missed = Game::default();
        missed.advance(&notes, 2.2);
        assert!(render(&missed, 2.2).contains("\x1b[90m ┆  \x1b[0m\x1b[90m ┆  "));
    }

    #[test]
    fn preview_fills_terminal_height_without_scrolling_last_line() {
        for height in [24, 48] {
            let mut buf = Vec::new();
            frame(
                &mut buf,
                &[],
                2.,
                "Hard",
                None,
                HighwayView {
                    color: false,
                    columns: 96,
                    height,
                    rows_per_second: 20,
                },
            )
            .unwrap();
            let text = String::from_utf8(buf).unwrap();
            assert_eq!(text.lines().count(), height);
            assert_eq!(
                text.lines().position(|s| s.contains("HIT LINE")),
                Some(height - 4)
            );
        }
    }

    #[test]
    fn practice_explains_the_frets_at_strum_time() {
        let notes = [Note {
            at: 1.,
            mask: 6,
            ..Default::default()
        }];
        let mut game = Game::default();
        game.practice = true;
        game.input(&notes, 1., 2, true);
        game.input(&notes, 1.01, 0, false);
        let mut buf = Vec::new();
        feedback_rail(&mut buf, &game, 1.02, false).unwrap();
        assert!(
            String::from_utf8(buf)
                .unwrap()
                .contains("Expected red+yellow · held red")
        );
    }

    #[test]
    fn tempo_changes_preserve_elapsed_time_and_offset() {
        let chart =
            "[Song]\nResolution = 192\nOffset = 0.25\n[SyncTrack]\n0 = B 120000\n192 = B 60000";
        let chart = format!(
            "{chart}\n[ExpertSingle]\n0 = N 0 384\n0 = N 1 0\n64 = N 2 0\n128 = N 5 0\n128 = N 1 0\n192 = N 6 0\n192 = N 0 0\n384 = N 7 0"
        );
        let (_, tracks) = crate::chart_summary(&chart);
        let notes = timeline(&chart_timing(&chart).unwrap(), &tracks[3]);
        assert_eq!(notes[0].ends[0], Some(1.75));
        assert_eq!(notes[0].at, 0.25);
        assert_eq!(notes[3].at, 0.75);
        assert_eq!(
            (notes[1].kind, notes[2].kind, notes[3].kind),
            (Kind::Hopo, Kind::Strum, Kind::Tap)
        );
    }

    #[test]
    fn chord_arrives_at_hit_line_on_audio_time() {
        let mut buf = Vec::new();
        frame(
            &mut buf,
            &[Note {
                at: 1.,
                mask: 3,
                visible_until: 1.,
                ..Default::default()
            }],
            1.,
            "Expert",
            None,
            HighwayView {
                color: false,
                rows_per_second: DEFAULT_ROWS_PER_SECOND,
                columns: 0,
                height: 0,
            },
        )
        .unwrap();
        assert!(
            String::from_utf8(buf)
                .unwrap()
                .contains("==▶ ▄▄▄ ▄▄▄ [_] [_] [_] ◀ HIT LINE")
        );
        assert_eq!(audio_clock("  1.00 M-A:  0.000 fd=0"), Some(1.));
        assert_eq!(audio_clock("nan M-A: nan"), None);
    }

    #[test]
    fn close_heads_keep_their_order_without_splitting_a_chord() {
        let notes = [
            (1., 3, Kind::Strum),
            (1.01, 1, Kind::Strum),
            (1.02, 2, Kind::Hopo),
        ]
        .map(|(at, mask, kind)| Note {
            at,
            mask,
            kind,
            visible_until: at,
            ..Default::default()
        });
        let mut buf = Vec::new();
        frame(
            &mut buf,
            &notes,
            1.,
            "Hard",
            None,
            HighwayView {
                color: false,
                rows_per_second: DEFAULT_ROWS_PER_SECOND,
                columns: 0,
                height: 0,
            },
        )
        .unwrap();
        let text = String::from_utf8(buf).unwrap();
        let highway: Vec<_> = text
            .lines()
            .filter(|l| l.starts_with("    │") || l.contains("HIT LINE"))
            .collect();
        assert!(highway[ROWS - 3].contains("│    ◀◆▶"));
        assert!(highway[ROWS - 2].contains("│▄▄▄     "));
        assert!(highway[ROWS - 1].contains("==▶ ▄▄▄ ▄▄▄"));
    }

    #[test]
    fn judgments_render_beneath_the_target_then_clear() {
        let notes = [1., 2.].map(|at| Note {
            at,
            mask: 5,
            visible_until: at,
            ..Default::default()
        });
        let mut game = Game::default();
        let rail = |game: &Game, now| {
            let mut buf = Vec::new();
            feedback_rail(&mut buf, game, now, false).unwrap();
            String::from_utf8(buf).unwrap()
        };
        game.input(&notes, 0.95, 5, true);
        assert!(rail(&game, 1.).contains("+   ─   +   ─   ─  HIT  50 ms EARLY"));
        assert!(!rail(&game, 1.5).contains("HIT"));
        game.advance(&notes, 2.11);
        assert!(rail(&game, 2.12).contains("x   ─   x   ─   ─  MISS"));
    }
}

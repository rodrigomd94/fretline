use std::{
    collections::BTreeMap,
    io::{self, BufRead, BufReader, IsTerminal, Write},
    path::Path,
    process::{Command, Stdio},
    time::{Duration, Instant},
};

use crate::{
    DIFFICULTIES, Instrument, Timing, Track, fields,
    game::{Game, Kind, Mode, Note},
    input::Inputs,
    instrument::Selection,
    results::ResultCard,
};

mod couch;
pub use couch::play_couch;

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
            let mut sustain_tempo = Vec::new();
            let len = *gem.lengths.iter().max().unwrap();
            if len > 0 {
                let idx = tempos.partition_point(|&(t, _, _)| t <= tick);
                sustain_tempo.push((at, 0., tempos[idx - 1].2 * f64::from(resolution)));
                for &(t, s, step) in tempos[idx..]
                    .iter()
                    .take_while(|&&(t, _, _)| t < tick.saturating_add(len))
                {
                    sustain_tempo.push((
                        s,
                        (t - tick) as f64 / f64::from(resolution),
                        step * f64::from(resolution),
                    ));
                }
            }
            latest = ends
                .iter()
                .flatten()
                .copied()
                .fold(latest.max(at), f64::max);
            Note {
                at,
                mask: gem.mask,
                kind,
                star: gem.star,
                ends,
                sustain_tempo,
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

// Fill only the note head, never the gap between lanes. Keep the shape as
// a second cue so a phrase still reads correctly with NO_COLOR.
const STAR_HEAD_INK: &str = "\x1b[1;97;44m";
// Darker than phrase tiles so lane/technique cues survive activation.
const POWER_ROAD: &str = "\x1b[48;5;17m";
const POWER_RAIL: &str = "\x1b[1;94m";
fn phrase_ink(kind: Kind) -> &'static str {
    match kind {
        Kind::Hopo => "\x1b[1;94m", // outline on the terminal background, not a solid tile
        Kind::Strum | Kind::Tap => STAR_HEAD_INK,
    }
}

fn frame(
    out: &mut impl Write,
    notes: &[Note],
    now: f64,
    difficulty: &str,
    player: Option<(&Game, u8, &str, Option<u8>)>,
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
    let side = player.is_some() && columns >= 82 && (height == 0 || height >= 21);
    let reserved = if player.is_none() {
        5
    } else if side {
        7
    } else {
        10
    } + usize::from(player.is_some_and(|(g, _, _, _)| g.mode == Mode::Standard));
    let count = if height == 0 {
        ROWS
    } else {
        height.saturating_sub(reserved).max(1)
    };
    let mode = if player.is_some() { "PLAY" } else { "PREVIEW" };
    writeln!(
        out,
        "\x1b[HFRETLINE  /  {mode}  /  {difficulty}   {now:7.2}s\x1b[K"
    )?;
    board(
        out,
        notes,
        now,
        player,
        Board {
            color,
            rows_per_second,
            count,
            pad,
            side,
        },
    )?;
    player_footer(out, now, player, view, pad, side)
}

type PlayerView<'a> = Option<(&'a Game, u8, &'a str, Option<u8>)>;

struct Board {
    color: bool,
    rows_per_second: u8,
    count: usize,
    pad: usize,
    side: bool,
}

fn board(
    out: &mut impl Write,
    notes: &[Note],
    now: f64,
    player: PlayerView<'_>,
    layout: Board,
) -> io::Result<()> {
    let Board {
        color,
        rows_per_second,
        count,
        pad,
        side,
    } = layout;
    let seconds_per_row = 1. / f64::from(rows_per_second);
    let mut rows = vec![(0u8, Kind::Strum); count];
    let mut stars = vec![false; count];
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
            stars[row as usize] = n.star.is_some_and(|(id, _)| {
                player.is_none_or(|(g, _, _, _)| g.mode == Mode::Standard && g.power.intact(id))
            });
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
                            && player.is_some_and(|(g, _, _, w)| {
                                w.unwrap_or(0) > 10 && g.holding(index, lane)
                            })
                        {
                            bent[i] |= 1 << lane;
                        }
                    }
                }
            }
        }
    }
    let blue =
        color && player.is_some_and(|(g, _, _, _)| g.mode == Mode::Standard && g.power.active());
    let (road, rail, reset) = if blue {
        (POWER_ROAD, POWER_RAIL, "\x1b[0m")
    } else {
        ("", "", "")
    };
    writeln!(
        out,
        "{:pad$}    {rail}╭─G───R───Y───B───O──╮{reset}\x1b[K",
        ""
    )?;
    let held = player.map_or(0, |(_, held, _, _)| held);
    for (i, (mask, kind)) in rows.into_iter().enumerate().rev() {
        if let Some((game, _, _, _)) = player.filter(|_| side) {
            score_panel_row(out, game, count - 1 - i, pad, color)?;
        } else {
            write!(out, "{:pad$}", "")?;
        }
        if i == 0 {
            write!(out, " {rail}==▶ {reset}{road}")?;
        } else {
            write!(out, "    {rail}│{reset}{road}")?;
        }
        if mask & 128 != 0 {
            if color {
                out.write_all(
                    if stars[i] {
                        phrase_ink(kind)
                    } else {
                        "\x1b[1;95m"
                    }
                    .as_bytes(),
                )?;
            }
            write!(
                out,
                "{}",
                match (kind, stars[i]) {
                    (Kind::Strum, false) => "━━━━━━━━━━━━━━━━━━━━",
                    (Kind::Hopo, false) => "━━━━━━━━━◀▶━━━━━━━━━",
                    (Kind::Tap, false) => "━━━━━━━━━✦✦━━━━━━━━━",
                    (Kind::Strum, true) => "━━━━━━━━━★━━━━━━━━━━",
                    (Kind::Hopo, true) => "────────⋆◇⋆─────────",
                    (Kind::Tap, true) => "━━━━━━━━✦★✦━━━━━━━━━",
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
                // Keep approaching heads and sustained lanes legible, even during a flash.
                if i == 0
                    && mask & bit == 0
                    && tails[i] & (bit | 128) == 0
                    && let Some((hit, bright)) =
                        player.and_then(|(g, _, _, _)| g.fret_flash(lane, now))
                {
                    if color {
                        if hit {
                            write!(out, "\x1b[{ink}m")?;
                        } else {
                            write!(out, "\x1b[1;91m")?;
                        }
                    }
                    write!(
                        out,
                        "{}",
                        match (hit, bright) {
                            (true, true) => "[__]",
                            (true, false) => "[_] ",
                            (false, true) => "╳╳╳ ",
                            (false, false) => " ×  ",
                        }
                    )?;
                    if color {
                        write!(out, "\x1b[0m{road}")?;
                    }
                    continue;
                }
                if i != 0 && (mask | tails[i]) & (bit | 128) == 0 {
                    write!(out, "    ")?;
                    continue;
                }
                if color {
                    if mask & bit != 0 && stars[i] {
                        out.write_all(phrase_ink(kind).as_bytes())?;
                    } else if mask & bit != 0 {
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
                    let head = match (kind, stars[i]) {
                        (Kind::Strum, false) => "▄▄▄ ",
                        (Kind::Hopo, false) => "◀◆▶ ",
                        (Kind::Tap, false) => "✦✦✦ ",
                        (Kind::Strum, true) => "▄★▄",
                        (Kind::Hopo, true) => "⋆◇⋆",
                        (Kind::Tap, true) => "✦★✦",
                    };
                    write!(out, "{head}")?;
                    if stars[i] {
                        if color {
                            write!(out, "\x1b[0m{road}")?;
                        }
                        write!(out, " ")?;
                        continue;
                    }
                } else if tails[i] & (bit | 128) != 0 {
                    write!(
                        out,
                        "{}",
                        if live[i] & (bit | 128) == 0 {
                            " ┆  "
                        } else if bent[i] & (bit | 128) != 0 {
                            let depth = player.and_then(|(_, _, _, w)| w).unwrap_or(0);
                            let phase = (i + (now.max(0.) * 8.) as usize) % 4;
                            match (phase, depth > 50) {
                                (0, true) => "╱   ",
                                (2, true) => "  ╲ ",
                                (0, _) => " ╱  ",
                                (2, _) => " ╲  ",
                                _ => " ┃  ",
                            }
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
                    write!(out, "\x1b[0m{road}")?;
                }
            }
        }
        write!(out, "{reset}{rail}")?;
        if i == 0 {
            write!(out, "◀ HIT LINE")?;
        } else {
            write!(out, "│")?;
        }
        writeln!(out, "{reset}\x1b[K")?;
    }
    Ok(())
}

fn player_footer(
    out: &mut impl Write,
    now: f64,
    player: PlayerView<'_>,
    view: HighwayView,
    pad: usize,
    side: bool,
) -> io::Result<()> {
    let HighwayView { color, columns, .. } = view;
    if let Some((g, _, hint, whammy)) = player {
        if g.mode == Mode::Standard {
            star_meter(out, g, now, columns, color)?;
        }
        write!(out, "{:pad$}", "")?;
        feedback_rail(out, g, now, color)?;
        if !side {
            let rock = g.rock.percent();
            let filled = usize::from(rock).div_ceil(10);
            let (state, ink) = match rock {
                0..=25 => ("DANGER", 91),
                26..=59 => ("Steady", 93),
                _ => ("Strong", 92),
            };
            if color {
                write!(out, "\x1b[{ink}m")?;
            }
            write!(
                out,
                "ROCK [{}{}] {rock:3}%  {state}",
                "█".repeat(filled),
                "─".repeat(10 - filled)
            )?;
            if !g.fail_enabled || g.practice {
                write!(out, " · No fail")?;
            }
            if color {
                write!(out, "\x1b[0m")?;
            }
            writeln!(out, "\x1b[K")?;
        }
        if !side && g.mode == Mode::Accuracy {
            writeln!(
                out,
                "TIMING {:6.2}%   SCORE {}   BEST {}\x1b[K",
                g.timing_percent(),
                g.score,
                g.best_combo
            )?;
        } else if !side {
            writeln!(
                out,
                "SCORE {:>7}   {}×{}{}   COMBO {}   BEST {}\x1b[K",
                g.score,
                if color {
                    tier_color(g.multiplier())
                } else {
                    ""
                },
                g.multiplier(),
                if color { "\x1b[0m" } else { "" },
                g.streak,
                g.best_combo
            )?;
        }
        if let Some(w) = whammy {
            let bars = usize::from(w).div_ceil(10);
            writeln!(
                out,
                "Whammy [{}{}] {w:3}%  {hint}\x1b[K",
                "█".repeat(bars),
                "─".repeat(10 - bars)
            )?;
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

// Each section is one phrase; the double divider is the activation threshold.
fn star_meter(
    out: &mut impl Write,
    g: &Game,
    now: f64,
    columns: usize,
    color: bool,
) -> io::Result<()> {
    let amount = g.power.percent();
    let (ink, state) = if g.power.active() {
        (96, "ACTIVE")
    } else if g.power.ready() {
        (93, "READY")
    } else {
        (36, "Charging")
    };
    // Align the 21-cell gauge with the highway if the full label and state fit.
    let pad = (columns.saturating_sub(21) / 2).saturating_sub(11);
    write!(out, "{:pad$}STAR POWER ", "")?;
    if color {
        write!(out, "\x1b[1;{ink}m")?;
    }
    let section = if (1..48).contains(&columns) { 1 } else { 4 };
    let filled = usize::from(amount) * 4 * section / 100;
    // Sweep just the last quarter of the filled gauge. No extra HUD line,
    // and READY/ACTIVE stays readable even when a new phrase is collected.
    let spark = g
        .power
        .collect_progress(now)
        .filter(|_| filled > 0)
        .map(|p| {
            let span = section.min(filled);
            filled - span + (p * span as f64) as usize
        });
    write!(out, "[")?;
    for i in 0..4 * section {
        if i > 0 && i % section == 0 {
            write!(out, "{}", if i == 2 * section { "║" } else { "│" })?;
        }
        if Some(i) == spark {
            if color {
                write!(out, "\x1b[1;97m")?;
            }
            write!(out, "✦")?;
            if color {
                write!(out, "\x1b[1;{ink}m")?;
            }
        } else {
            write!(out, "{}", if i < filled { "█" } else { "·" })?;
        }
    }
    write!(out, "] {amount:3}% {state}")?;
    if g.power.active() {
        write!(out, " ×{}", g.multiplier())?;
    }
    if color {
        write!(out, "\x1b[0m")?;
    }
    if g.power.ready() && columns >= 82 {
        write!(out, " · Enter / SP")?;
    }
    writeln!(out, "\x1b[K")
}

// A fixed-width instrument panel, separated from the highway by a gutter.
fn tier_color(mult: u64) -> &'static str {
    match mult {
        1 => "\x1b[1;97m",
        2 => "\x1b[1;96m",
        3 => "\x1b[1;93m",
        _ => "\x1b[1;95m",
    }
}
fn score_panel_row(
    out: &mut impl Write,
    g: &Game,
    row: usize,
    pad: usize,
    color: bool,
) -> io::Result<()> {
    let text = match row {
        0 if g.practice || !g.fail_enabled => "  No fail".to_string(),
        1 if g.mode == Mode::Accuracy => "╭─ ACCURACY ──────╮".to_owned(),
        4 if g.mode == Mode::Accuracy => format!("│ {:>11.2}%    │", g.timing_percent()),
        5 if g.mode == Mode::Accuracy => format!("│ Combo {:>9}  │", g.streak),
        1 => "╭─ SCORE ─────────╮".to_owned(),
        2 => format!("│ {:>15} │", g.score),
        3 => "├─────────────────┤".into(),
        4 => format!("│  ×{}   {:>4} combo │", g.multiplier(), g.streak),
        5 => {
            let fill = if g.streak >= 30 { 10 } else { g.streak % 10 };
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
    let gutter = pad.saturating_sub(26);
    let width = pad - gutter - 6;
    write!(out, "{:gutter$}", "")?;
    let rock = g.rock.percent();
    let ink = match rock {
        0..=25 => 91,
        26..=59 => 93,
        _ => 92,
    };
    if color {
        write!(out, "\x1b[{ink}m")?;
    }
    match row {
        0 => write!(out, " ROCK ")?,
        1..=10 => write!(
            out,
            " │{}│  ",
            if 11 - row <= usize::from(rock).div_ceil(10) {
                "█"
            } else {
                " "
            }
        )?,
        11 => write!(out, "{rock:>3}%  ")?,
        12 if rock <= 25 => write!(out, " LOW! ")?,
        _ => write!(out, "      ")?,
    }
    if color {
        write!(out, "\x1b[0m")?;
    }
    if color && matches!(row, 2 | 4 | 5) {
        write!(
            out,
            "{}",
            if g.mode == Mode::Standard && row != 2 {
                tier_color(g.multiplier())
            } else {
                "\x1b[1;96m"
            }
        )?;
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
    part: Option<Instrument>,
    level: Option<&str>,
    riff: Option<crate::Riff>,
) -> Result<(), String> {
    let crate::Chart { tracks, timing, .. } = crate::load_chart(dir)?;
    let parts: Vec<_> = tracks.keys().copied().collect();
    let first = *parts.first().ok_or("no supported five-fret parts")?;
    let interactive = playable && io::stdin().is_terminal();
    let part_names: Vec<_> = parts.iter().map(ToString::to_string).collect();
    let part = match part {
        Some(p) if !tracks.contains_key(&p) => {
            return Err(format!(
                "{p} unavailable. Available: {}",
                part_names.join(", ")
            ));
        }
        Some(p) => p,
        None if interactive && level.is_none() && parts.len() > 1 => {
            parts[prompt("instrument", &part_names, 0)?]
        }
        None => first,
    };
    let levels = &tracks[&part];
    let available: Vec<_> = (0..4).filter(|&i| !levels[i].is_empty()).collect();
    let names: Vec<_> = available.iter().map(|&i| DIFFICULTIES[i]).collect();
    let last = names.len() - 1;
    let pos = match level {
        Some(s) => names
            .iter()
            .position(|n| n.eq_ignore_ascii_case(s))
            .ok_or_else(|| {
                format!(
                    "{part} difficulty {s:?} unavailable. Available: {}",
                    names.join(", ")
                )
            })?,
        None if interactive && last > 0 => prompt(&format!("{part} difficulty"), &names, last)?,
        None => last,
    };
    let choice = Selection {
        part,
        level: available[pos],
    };
    let mut notes = calibrated_timeline(timing, &levels[choice.level])?;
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
    if riff.is_none()
        && let Some(input) = &mut guitar
    {
        full_session(dir, &audio, &notes, choice, input, false)?;
        return Ok(());
    }
    for pass in 1..=riff.map_or(1, |r| r.passes) {
        let heading = riff.map_or_else(
            || choice.to_string(),
            |r| format!("{choice}   LOOP {pass}/{}", r.passes),
        );
        if play_pass(
            &audio,
            &notes,
            &heading,
            guitar.as_mut(),
            riff,
            false,
            crate::settings::mode()?,
        )?
        .is_none()
        {
            break;
        }
    }
    Ok(())
}

fn prompt(label: &str, names: &[impl AsRef<str>], default: usize) -> Result<usize, String> {
    eprintln!("Choose {label}:");
    for (i, name) in names.iter().enumerate() {
        eprintln!("  {}. {}", i + 1, name.as_ref());
    }
    loop {
        eprint!(
            "Type a number or name [Enter: {}]: ",
            names[default].as_ref()
        );
        io::stderr().flush().map_err(|e| e.to_string())?;
        let mut input = String::new();
        if io::stdin()
            .read_line(&mut input)
            .map_err(|e| e.to_string())?
            == 0
        {
            return Err(format!("{label} selection cancelled"));
        }
        let input = input.trim();
        if input.is_empty() {
            return Ok(default);
        }
        if let Some(i) = names.iter().enumerate().position(|(i, n)| {
            n.as_ref().eq_ignore_ascii_case(input) || input.parse::<usize>() == Ok(i + 1)
        }) {
            return Ok(i);
        }
        eprintln!("Choose a listed {label}.");
    }
}

pub fn play_selected(
    dir: &Path,
    choice: Selection,
    guitar: &mut Inputs,
) -> Result<Option<ResultCard>, String> {
    let crate::Chart { tracks, timing, .. } = crate::load_chart(dir)?;
    let track = tracks
        .get(&choice.part)
        .and_then(|levels| levels.get(choice.level))
        .filter(|t| !t.is_empty())
        .ok_or("Selected track is no longer available")?;
    let notes = calibrated_timeline(timing, track)?;
    let audio = crate::audio::SongAudio::discover(dir)?;
    full_session(dir, &audio, &notes, choice, guitar, true)
}

fn full_session(
    dir: &Path,
    audio: &crate::audio::SongAudio,
    notes: &[Note],
    choice: Selection,
    guitar: &mut Inputs,
    library: bool,
) -> Result<Option<ResultCard>, String> {
    let mode = crate::settings::mode()?;
    let key = crate::results::key(dir, choice, mode).map_err(|e| e.to_string())?;
    let heading = format!("{choice} · {}", mode.name());
    loop {
        let Some(card) = play_pass(audio, notes, &heading, Some(guitar), None, library, mode)?
        else {
            return Ok(None);
        };
        if !crate::results::screen(guitar, &card, &key, &choice.to_string(), library)? {
            return Ok(Some(card));
        }
    }
}

enum Stop {
    Finished,
    Failed,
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
    mode: Mode,
) -> Result<Option<ResultCard>, String> {
    let begin = riff.map_or(0., |r| r.start);
    let end = riff.map(|r| r.end);
    let mut song_at = begin;
    let mut game = Game::default();
    game.mode = mode;
    game.practice = riff.is_some();
    game.fail_enabled = guitar.is_some() && !game.practice && crate::settings::fail_enabled()?;
    let mut practiced = riff.is_some();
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
            Stop::Finished | Stop::Failed => {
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
                        mode: game.mode,
                        hits: game.hits,
                        misses: game.misses,
                        timing: game.timing_percent(),
                        failed: game.failed(),
                        eligible: !practiced && !game.failed(),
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
                        practiced = true;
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
                        d.game.mode = game.mode;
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
        let mode = self.game.mode;
        self.game = Game::default();
        self.game.mode = mode;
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
    let stop = playback(audio, start, end, |out, clock, now| {
        if let Some(guitar) = &mut guitar {
            let keys = guitar.events(false, |when, _, held, strum| {
                let at = clock_at(clock, when);
                if at >= start {
                    game.input(notes, at, held, strum.is_some());
                }
            })?;
            if guitar.quit {
                return Ok(Some(Stop::Quit));
            }
            game.advance(notes, now);
            game.whammy(notes, now, guitar.whammy().unwrap_or(0));
            if keys.contains(&crossterm::event::KeyCode::Enter) {
                game.activate(now);
            }
            if game.failed() {
                return Ok(Some(Stop::Failed));
            }
            if keys.iter().any(|k| *k != crossterm::event::KeyCode::Enter) {
                return Ok(Some(Stop::Paused(now.max(start))));
            }
        }
        let (columns, height) = crossterm::terminal::size().unwrap_or_default();
        frame(
            out,
            notes,
            now,
            heading,
            guitar
                .as_ref()
                .map(|g| (&*game, g.held(), g.hint(), g.whammy())),
            HighwayView {
                color,
                rows_per_second: rate,
                columns: columns.into(),
                height: height.into(),
            },
        )?;
        Ok(None)
    })?;
    if matches!(stop, Stop::Finished) && guitar.is_some() {
        game.advance(notes, f64::INFINITY);
        if game.failed() {
            return Ok(Stop::Failed);
        }
        println!(
            "Finished: {} points · best combo {} · {} hits, {} misses.\n{}",
            game.score, game.best_combo, game.hits, game.misses, game.strums
        );
    }
    Ok(stop)
}

// Own the single ffplay process, clock anchors and frame cadence for any layout.
fn playback(
    audio: &crate::audio::SongAudio,
    start: f64,
    end: Option<f64>,
    mut draw: impl FnMut(
        &mut io::BufWriter<io::StdoutLock<'_>>,
        (f64, Instant),
        f64,
    ) -> io::Result<Option<Stop>>,
) -> Result<Stop, String> {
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
    let mut stop = None;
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
            stop = draw(&mut out, clock, now)?;
            if stop.is_some() {
                return Ok(());
            }
            drew = true;
            std::thread::sleep(period.saturating_sub(tick.elapsed()));
        }
    })();
    if display.is_err() || stop.is_some() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let diagnostic = reader
        .join()
        .map_err(|_| "audio-clock reader stopped")?
        .map_err(|e| e.to_string())?;
    display.map_err(|e| e.to_string())?;
    if let Some(stop) = stop {
        return Ok(stop);
    }
    if !status.success() || !drew {
        return Err(format!(
            "ffplay ended without usable playback ({status}): {diagnostic}"
        ));
    }
    Ok(Stop::Finished)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn authored_phrases_charge_activate_and_expire_in_song_time() {
        let text = "[Song]\nResolution = 100\n[ExpertSingle]\n0 = S 2 101\n0 = N 0 0\n100 = N 0 0\n200 = S 2 1\n200 = N 0 0\n300 = N 0 0\n400 = N 0 0";
        let notes = timeline(
            &chart_timing(text).unwrap(),
            &crate::chart_summary(text).1[&Instrument::Lead][3],
        );
        assert_eq!(
            notes.iter().map(|n| n.star).collect::<Vec<_>>(),
            [
                Some((0, false)),
                Some((0, true)),
                Some((200, true)),
                None,
                None
            ]
        );
        let mut g = Game::default();
        for n in &notes[..3] {
            g.input(&notes, n.at, 1, true);
        }
        assert_eq!(g.power.percent(), 50);
        g.activate(1.);
        assert_eq!(g.multiplier(), 2);
        g.input(&notes, 1.5, 1, true);
        assert_eq!(g.score, 250);
        g.advance(&notes, 9.);
        assert!(!g.power.active());
        let mut missed = Game::default();
        for n in &notes[1..3] {
            missed.input(&notes, n.at, 1, true);
        }
        assert_eq!(missed.power.percent(), 25);
        missed.activate(1.);
        assert!(!missed.power.active());
        let mut accuracy = Game::default();
        accuracy.mode = Mode::Accuracy;
        for n in &notes {
            accuracy.input(&notes, n.at, 1, true);
        }
        assert_eq!(accuracy.power.percent(), 0);
    }

    #[test]
    fn phrase_and_meter_are_visible_at_the_target_in_standard_only() {
        let notes = [
            Note {
                at: 1.,
                mask: 3,
                star: Some((0, true)),
                ..Default::default()
            },
            Note {
                at: 2.,
                mask: 4,
                kind: Kind::Hopo,
                star: Some((1, true)),
                ..Default::default()
            },
        ]
        .map(|mut n| {
            n.visible_until = n.at;
            n
        });
        let render = |g: &Game, now, columns, color| {
            let mut buf = Vec::new();
            frame(
                &mut buf,
                &notes,
                now,
                "Expert",
                Some((g, 0, "", None)),
                HighwayView {
                    color,
                    rows_per_second: 20,
                    columns,
                    height: 28,
                },
            )
            .unwrap();
            String::from_utf8(buf).unwrap()
        };
        let mut g = Game::default();
        let empty = render(&g, 1., 96, false);
        assert!(empty.contains("▄★▄ ▄★▄"));
        let tile = format!("{STAR_HEAD_INK}▄★▄\x1b[0m ");
        assert!(render(&g, 1., 96, true).contains(&tile.repeat(2)));
        assert!(
            empty
                .lines()
                .skip_while(|l| !l.contains("HIT LINE"))
                .nth(1)
                .unwrap()
                .contains("STAR POWER [····│····║····│····]   0% Charging")
        );
        g.input(&notes, 1., 3, true);
        let hopo = render(&g, 2., 96, true);
        assert!(hopo.contains("\x1b[1;94m⋆◇⋆\x1b[0m "));
        assert!(!hopo.contains(STAR_HEAD_INK));
        assert!(render(&g, 2., 96, false).contains("⋆◇⋆ "));
        g.input(&notes, 2., 4, true);
        assert!(render(&g, 2., 40, false).contains("STAR POWER [█│✦║·│·]  50% READY"));
        assert!(render(&g, 2.3, 96, false).contains("[████│██✦█║"));
        assert!(render(&g, 2.5, 40, false).contains("STAR POWER [█│█║·│·]  50% READY"));
        assert!(!render(&g, 2., 96, true).contains(POWER_ROAD));
        g.activate(2.);
        let active = render(&g, 2., 96, true);
        assert!(active.contains(POWER_ROAD) && active.contains("50% ACTIVE ×2"));
        let mono = render(&g, 2., 96, false);
        assert!(mono.contains("50% ACTIVE ×2") && !mono.contains(POWER_ROAD));
        g.advance(&notes, 10.);
        assert!(!render(&g, 10., 96, true).contains(POWER_ROAD));
        let mut accuracy = Game::default();
        accuracy.mode = Mode::Accuracy;
        let plain = render(&accuracy, 1., 96, true);
        assert!(
            !plain.contains('★') && !plain.contains("STAR POWER") && !plain.contains(STAR_HEAD_INK)
        );
    }

    #[test]
    fn missed_phrase_loses_its_stars_but_the_next_phrase_stays_blue() {
        let notes = [
            (1., 0, false),
            (1.2, 0, false),
            (1.5, 0, true),
            (1.7, 42, true),
        ]
        .map(|(at, id, last)| Note {
            at,
            mask: 1,
            star: Some((id, last)),
            visible_until: at,
            ..Default::default()
        });
        let mut g = Game::default();
        g.input(&notes, 1., 1, true);
        g.advance(&notes, 1.32);
        let mut buf = Vec::new();
        frame(
            &mut buf,
            &notes,
            1.32,
            "Expert",
            Some((&g, 0, "", None)),
            HighwayView {
                color: true,
                columns: 96,
                height: 28,
                rows_per_second: 20,
            },
        )
        .unwrap();
        let screen = String::from_utf8(buf).unwrap();
        assert_eq!(screen.matches(STAR_HEAD_INK).count(), 1);
        assert!(screen.contains("\x1b[1;92m▄▄▄ "));
        g.input(&notes, 1.5, 1, true);
        assert_eq!(g.power.percent(), 0);
        assert!(g.power.collect_progress(1.5).is_none());
        g.input(&notes, 1.7, 1, true);
        assert_eq!(g.power.percent(), 25);
        assert_eq!(g.power.collect_progress(1.7), Some(0.));
    }

    #[test]
    fn wide_panel_places_vertical_gauge_beside_colored_multiplier() {
        let mut g = Game::default();
        g.streak = 20;
        let mut buf = Vec::new();
        frame(
            &mut buf,
            &[],
            0.,
            "Expert",
            Some((&g, 0, "", None)),
            HighwayView {
                color: true,
                rows_per_second: 20,
                columns: 96,
                height: 30,
            },
        )
        .unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert!(
            text.lines()
                .any(|l| l.contains("│ │") && l.contains("\x1b[1;93m│  ×3"))
        );
        assert_eq!(text.lines().filter(|l| l.contains("│█│")).count(), 5);
        assert!(!text.contains("ROCK ["));
    }

    #[test]
    fn held_points_are_live_tempo_aware_and_stop_on_release() {
        let text = "[Song]\nResolution = 96\n[SyncTrack]\n0 = B 120000\n96 = B 60000\n[ExpertSingle]\n0 = N 0 288";
        let notes = timeline(
            &chart_timing(text).unwrap(),
            &crate::chart_summary(text).1[&Instrument::Lead][3],
        );
        for (mode, expected) in [
            (Mode::Standard, [62, 75, 87, 100]),
            (Mode::Accuracy, [1000; 4]),
        ] {
            let mut g = Game::default();
            g.mode = mode;
            g.input(&notes, 0., 1, true);
            for (t, score) in [0.25, 0.5, 1., 1.5].into_iter().zip(expected) {
                g.advance(&notes, t);
                g.advance(&notes, t);
                assert_eq!(g.score, score);
            }
            g.input(&notes, 1.5, 0, false);
            g.advance(&notes, 3.);
            assert_eq!((g.score, g.dropped, g.completed), (expected[3], 1, 0));
        }
        let mut g = Game::default();
        g.input(&notes, 0., 1, true);
        g.advance(&notes, f64::INFINITY);
        assert_eq!((g.score, g.completed), (125, 1));
    }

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
                Some((g, 0, "", None)),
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
        g.input(&notes, 1., 0, true);
        assert!(render(&g, 1.05).contains("\x1b[91m[__]\x1b[0m"));
        assert!(render(&g, 1.10).contains("\x1b[91m[_] \x1b[0m"));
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
        let notes = timeline(
            &chart_timing(&chart).unwrap(),
            &tracks[&Instrument::Lead][3],
        );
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

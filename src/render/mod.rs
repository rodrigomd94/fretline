//! Zero-allocation-per-frame ANSI highway, HUD, and co-op split renderer.
pub mod couch;

use std::{
    fmt::Write as _,
    io::{self, Write},
};

use crate::{
    game::{FretFlash, Game, Judgment, Kind, Mode, Note},
    instrument::FretMask,
};

pub const DEFAULT_ROWS: usize = 14;
pub const DEFAULT_ROWS_PER_SECOND: u8 = 20;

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

#[derive(Clone, Copy)]
pub struct HighwayView {
    pub color: bool,
    pub rows_per_second: u8,
    pub columns: usize,
    pub height: usize,
}

#[derive(Clone, Copy)]
pub struct PlayerHud<'a> {
    pub game: &'a Game,
    pub held: FretMask,
    pub hint: &'a str,
    pub whammy: Option<u8>,
}

#[derive(Clone, Copy)]
pub struct BoardLayout {
    pub color: bool,
    pub rows_per_second: u8,
    pub count: usize,
    pub pad: usize,
    pub side: bool,
}

#[derive(Clone, Copy, Default)]
struct RowCell {
    mask: FretMask,
    kind: Kind,
    star: bool,
    tails: FretMask,
    live: FretMask,
    bent: FretMask,
}

/// Reusable per-frame scratch buffers to avoid steady-state heap allocations at 60-120 FPS.
#[derive(Default)]
pub struct BoardBuf {
    rows: Vec<RowCell>,
    panel_line: String,
    couch_row: Vec<u8>,
}

impl BoardBuf {
    fn prepare(&mut self, count: usize) {
        self.rows.clear();
        self.rows.resize(count, RowCell::default());
    }
}

pub fn scroll_rate() -> Result<u8, String> {
    match std::env::var("FRETLINE_SCROLL") {
        Err(std::env::VarError::NotPresent) => Ok(DEFAULT_ROWS_PER_SECOND),
        value => value
            .ok()
            .and_then(|s| s.parse::<u8>().ok())
            .filter(|n| (8..=30).contains(n))
            .ok_or_else(|| "FRETLINE_SCROLL must be 8–30 rows per second (default 20)".into()),
    }
}

fn write_repeat(out: &mut impl Write, s: &str, count: usize) -> io::Result<()> {
    for _ in 0..count {
        out.write_all(s.as_bytes())?;
    }
    Ok(())
}

fn write_fret_names(out: &mut impl Write, mask: FretMask) -> io::Result<()> {
    if mask.is_empty() || mask.is_open() {
        return out.write_all(b"open");
    }
    let mut first = true;
    for (i, name) in ["green", "red", "yellow", "blue", "orange"]
        .into_iter()
        .enumerate()
    {
        if mask.contains_lane(i) {
            if !first {
                out.write_all(b"+")?;
            }
            out.write_all(name.as_bytes())?;
            first = false;
        }
    }
    Ok(())
}

fn feedback_rail(out: &mut impl Write, game: &Game, now: f64, color: bool) -> io::Result<()> {
    use Judgment::*;
    let Some(p) = game.pulse(now) else {
        return writeln!(out, "     ────────────────────\x1b[K");
    };
    let hit = matches!(p.judgment, Hit(_));
    if color {
        out.write_all(if hit { b"\x1b[1;92m" } else { b"\x1b[1;91m" })?;
    }
    out.write_all(b"     ")?;
    for lane in 0..5 {
        let active = p.lanes.contains_lane_or_open(lane);
        out.write_all(match (active, hit) {
            (true, true) => " +  ".as_bytes(),
            (true, false) => " x  ".as_bytes(),
            _ => " ─  ".as_bytes(),
        })?;
    }
    match p.judgment {
        Hit(ms) if ms.abs() <= 25 => out.write_all(b"HIT  ON TIME")?,
        Hit(ms) => write!(
            out,
            "HIT  {} ms {}",
            ms.abs(),
            if ms < 0 { "EARLY" } else { "LATE" }
        )?,
        Miss => out.write_all(b"MISS")?,
        OutsideWindow(ms) => write!(
            out,
            "{} ms TOO {}",
            ms.abs(),
            if ms < 0 { "EARLY" } else { "LATE" }
        )?,
        WrongFrets(held) if game.practice => {
            out.write_all(b"Expected ")?;
            write_fret_names(out, p.lanes)?;
            out.write_all(" · held ".as_bytes())?;
            write_fret_names(out, held)?;
        }
        WrongFrets(_) => out.write_all(b"WRONG FRETS")?,
        ExtraStrum => out.write_all(b"EXTRA STRUM")?,
        Dropped => out.write_all(b"HOLD DROPPED")?,
    }
    if color {
        out.write_all(b"\x1b[0m")?;
    }
    writeln!(out, "\x1b[K")
}

pub fn frame(
    out: &mut impl Write,
    buf: &mut BoardBuf,
    notes: &[Note],
    now: f64,
    difficulty: &str,
    player: Option<PlayerHud<'_>>,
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
    } + usize::from(player.is_some_and(|p| p.game.mode == Mode::Standard));
    let count = if height == 0 {
        DEFAULT_ROWS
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
        buf,
        notes,
        now,
        player,
        BoardLayout {
            color,
            rows_per_second,
            count,
            pad,
            side,
        },
    )?;
    player_footer(out, now, player, view, pad, side)
}

pub fn board(
    out: &mut impl Write,
    buf: &mut BoardBuf,
    notes: &[Note],
    now: f64,
    player: Option<PlayerHud<'_>>,
    layout: BoardLayout,
) -> io::Result<()> {
    let BoardLayout {
        color,
        rows_per_second,
        count,
        pad,
        side,
    } = layout;
    let seconds_per_row = 1. / f64::from(rows_per_second);
    buf.prepare(count);
    let first = notes.partition_point(|n| n.visible_until < now - seconds_per_row / 2.);
    let mut next_free = 0isize;
    let whammy_active = player.is_some_and(|p| p.whammy.unwrap_or(0) > 10);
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
            let cell = &mut buf.rows[row as usize];
            cell.mask = n.mask;
            cell.kind = n.kind;
            cell.star = n.star.is_some_and(|phrase| {
                player
                    .is_none_or(|p| p.game.mode == Mode::Standard && p.game.power.intact(phrase.id))
            });
        }
        if !n.sustain_mask.is_empty() {
            let start_row = (row + 1).max(0) as usize;
            for (lane, end) in n.sustains() {
                let good = !player.is_some_and(|p| p.game.dead_tail(index, lane));
                // Hoist active-hold check outside the row loop.
                let is_bent = good
                    && whammy_active
                    && n.at <= now
                    && player.is_some_and(|p| p.game.holding(index, lane));
                let bit = FretMask::lane(lane);
                for (i, cell) in buf.rows.iter_mut().enumerate().skip(start_row) {
                    if now + i as f64 * seconds_per_row > end {
                        break;
                    }
                    cell.tails |= bit;
                    if good {
                        cell.live |= bit;
                        if is_bent {
                            cell.bent |= bit;
                        }
                    }
                }
            }
        }
    }
    let blue =
        color && player.is_some_and(|p| p.game.mode == Mode::Standard && p.game.power.active());
    let (road, rail, reset) = if blue {
        (POWER_ROAD, POWER_RAIL, "\x1b[0m")
    } else {
        ("", "", "")
    };
    let fg_reset = if blue { "\x1b[39;22m" } else { "\x1b[0m" };
    writeln!(
        out,
        "{:pad$}    {rail}╭─G───R───Y───B───O──╮{reset}\x1b[K",
        ""
    )?;
    let held = player.map_or(FretMask::EMPTY, |p| p.held);
    let whammy_depth = player.and_then(|p| p.whammy).unwrap_or(0);
    let whammy_tick = (now.max(0.) * 8.) as usize;
    for i in (0..count).rev() {
        let cell = buf.rows[i];
        if let Some(p) = player.filter(|_| side) {
            score_panel_row(out, &mut buf.panel_line, p.game, count - 1 - i, pad, color)?;
        } else {
            write!(out, "{:pad$}", "")?;
        }
        if i == 0 {
            write!(out, " {rail}==▶ {reset}{road}")?;
        } else {
            write!(out, "    {rail}│{reset}{road}")?;
        }
        if cell.mask.is_open() {
            if color {
                out.write_all(
                    if cell.star {
                        phrase_ink(cell.kind)
                    } else {
                        "\x1b[1;95m"
                    }
                    .as_bytes(),
                )?;
            }
            out.write_all(
                match (cell.kind, cell.star) {
                    (Kind::Strum, false) => "━━━━━━━━━━━━━━━━━━━━",
                    (Kind::Hopo, false) => "━━━━━━━━━◀▶━━━━━━━━━",
                    (Kind::Tap, false) => "━━━━━━━━━✦✦━━━━━━━━━",
                    (Kind::Strum, true) => "━━━━━━━━━★━━━━━━━━━━",
                    (Kind::Hopo, true) => "────────⋆◇⋆─────────",
                    (Kind::Tap, true) => "━━━━━━━━✦★✦━━━━━━━━━",
                }
                .as_bytes(),
            )?;
            if color {
                out.write_all(b"\x1b[0m")?;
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
                let has_head = cell.mask.contains_lane(lane);
                let has_tail = cell.tails.contains_lane_or_open(lane);
                // Keep approaching heads and sustained lanes legible, even during a flash.
                if i == 0
                    && !has_head
                    && !has_tail
                    && let Some(FretFlash { hit, bright }) =
                        player.and_then(|p| p.game.fret_flash(lane, now))
                {
                    if color {
                        if hit {
                            write!(out, "\x1b[{ink}m")?;
                        } else {
                            out.write_all(b"\x1b[1;91m")?;
                        }
                    }
                    out.write_all(
                        match (hit, bright) {
                            (true, true) => "[__]",
                            (true, false) => "[_] ",
                            (false, true) => "╳╳╳ ",
                            (false, false) => " ×  ",
                        }
                        .as_bytes(),
                    )?;
                    if color {
                        out.write_all(fg_reset.as_bytes())?;
                    }
                    continue;
                }
                if i != 0 && !has_head && !has_tail {
                    out.write_all(b"    ")?;
                    continue;
                }
                let star_bg = has_head && cell.star && !matches!(cell.kind, Kind::Hopo);
                if color {
                    if has_head && cell.star {
                        out.write_all(phrase_ink(cell.kind).as_bytes())?;
                    } else if has_head {
                        write!(out, "\x1b[1;{ink}m")?;
                    } else if has_tail && !cell.live.contains_lane_or_open(lane) {
                        out.write_all(b"\x1b[90m")?;
                    } else if cell.tails.is_open() {
                        out.write_all(b"\x1b[95m")?;
                    } else if has_tail || i == 0 {
                        write!(out, "\x1b[{ink}m")?;
                    } else {
                        out.write_all(b"\x1b[2m")?;
                    }
                }
                if has_head {
                    let glyph = match (cell.kind, cell.star) {
                        (Kind::Strum, false) => "▄▄▄ ",
                        (Kind::Hopo, false) => "◀◆▶ ",
                        (Kind::Tap, false) => "✦✦✦ ",
                        (Kind::Strum, true) => "▄★▄",
                        (Kind::Hopo, true) => "⋆◇⋆",
                        (Kind::Tap, true) => "✦★✦",
                    };
                    out.write_all(glyph.as_bytes())?;
                    if cell.star {
                        if color {
                            if star_bg {
                                write!(out, "\x1b[0m{road}")?;
                            } else {
                                out.write_all(fg_reset.as_bytes())?;
                            }
                        }
                        out.write_all(b" ")?;
                        continue;
                    }
                } else if has_tail {
                    out.write_all(
                        if !cell.live.contains_lane_or_open(lane) {
                            " ┆  "
                        } else if cell.bent.contains_lane_or_open(lane) {
                            let phase = (i + whammy_tick) % 4;
                            match (phase, whammy_depth > 50) {
                                (0, true) => "╱   ",
                                (2, true) => "  ╲ ",
                                (0, _) => " ╱  ",
                                (2, _) => " ╲  ",
                                _ => " ┃  ",
                            }
                        } else {
                            " ┃  "
                        }
                        .as_bytes(),
                    )?;
                } else if i == 0 && held.contains_lane(lane) {
                    write!(out, "({label}) ")?;
                } else {
                    out.write_all(b"[_] ")?;
                }
                if color {
                    out.write_all(fg_reset.as_bytes())?;
                }
            }
        }
        write!(out, "{reset}{rail}")?;
        if i == 0 {
            out.write_all("◀ HIT LINE".as_bytes())?;
        } else {
            out.write_all("│".as_bytes())?;
        }
        writeln!(out, "{reset}\x1b[K")?;
    }
    Ok(())
}

fn player_footer(
    out: &mut impl Write,
    now: f64,
    player: Option<PlayerHud<'_>>,
    view: HighwayView,
    pad: usize,
    side: bool,
) -> io::Result<()> {
    let HighwayView { color, columns, .. } = view;
    if let Some(PlayerHud {
        game: g,
        hint,
        whammy,
        ..
    }) = player
    {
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
            out.write_all(b"ROCK [")?;
            write_repeat(out, "█", filled)?;
            write_repeat(out, "─", 10 - filled)?;
            write!(out, "] {rock:3}%  {state}")?;
            if !g.fail_enabled || g.practice {
                out.write_all(" · No fail".as_bytes())?;
            }
            if color {
                out.write_all(b"\x1b[0m")?;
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
            out.write_all(b"Whammy [")?;
            write_repeat(out, "█", bars)?;
            write_repeat(out, "─", 10 - bars)?;
            writeln!(out, "] {w:3}%  {hint}\x1b[K")?;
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
    out.write_all(b"\x1b[J")?;
    out.flush()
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
    out.write_all(b"[")?;
    for i in 0..4 * section {
        if i > 0 && i % section == 0 {
            out.write_all(if i == 2 * section { "║" } else { "│" }.as_bytes())?;
        }
        if Some(i) == spark {
            if color {
                out.write_all(b"\x1b[1;97m")?;
            }
            out.write_all("✦".as_bytes())?;
            if color {
                write!(out, "\x1b[1;{ink}m")?;
            }
        } else {
            out.write_all(if i < filled { "█" } else { "·" }.as_bytes())?;
        }
    }
    write!(out, "] {amount:3}% {state}")?;
    if g.power.active() {
        write!(out, " ×{}", g.multiplier())?;
    }
    if color {
        out.write_all(b"\x1b[0m")?;
    }
    if g.power.ready() && columns >= 82 {
        out.write_all(" · Enter / SP".as_bytes())?;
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
    text: &mut String,
    g: &Game,
    row: usize,
    pad: usize,
    color: bool,
) -> io::Result<()> {
    text.clear();
    // Every bordered box row is strictly 19 display columns wide.
    match row {
        0 if g.practice || !g.fail_enabled => text.push_str("  No fail"),
        1 if g.mode == Mode::Accuracy => text.push_str("╭─ ACCURACY ──────╮"),
        4 if g.mode == Mode::Accuracy => {
            let _ = write!(text, "│ {:>11.2}%    │", g.timing_percent());
        }
        5 if g.mode == Mode::Accuracy => {
            let _ = write!(text, "│ Combo {:>9} │", g.streak);
        }
        1 => text.push_str("╭─ SCORE ─────────╮"),
        2 => {
            let _ = write!(text, "│ {:>15} │", g.score);
        }
        3 => text.push_str("├─────────────────┤"),
        4 => {
            let _ = write!(text, "│  ×{}  {:>4} combo │", g.multiplier(), g.streak);
        }
        5 => {
            let fill = if g.streak >= 30 { 10 } else { g.streak % 10 };
            text.push_str("│   ");
            for _ in 0..fill {
                text.push('━');
            }
            for _ in 0..(10 - fill) {
                text.push('┄');
            }
            text.push_str("    │");
        }
        6 => {
            let _ = write!(text, "│ Best {:>10} │", g.best_combo);
        }
        7 => text.push_str("╰─────────────────╯"),
        9 => {
            let _ = write!(text, "  Hits     {}", g.hits);
        }
        10 => {
            let _ = write!(text, "  Misses   {}", g.misses);
        }
        11 => {
            let _ = write!(text, "  Held     {}", g.completed);
        }
        12 => {
            let _ = write!(text, "  Dropped  {}", g.dropped);
        }
        _ => {}
    }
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
        0 => out.write_all(b" ROCK ")?,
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
        12 if rock <= 25 => out.write_all(b" LOW! ")?,
        _ => out.write_all(b"      ")?,
    }
    if color {
        out.write_all(b"\x1b[0m")?;
    }
    if color && matches!(row, 2 | 4 | 5) {
        out.write_all(
            if g.mode == Mode::Standard && row != 2 {
                tier_color(g.multiplier())
            } else {
                "\x1b[1;96m"
            }
            .as_bytes(),
        )?;
    }
    write!(out, "{text:<width$.width$}")?;
    if color && matches!(row, 2 | 4 | 5) {
        out.write_all(b"\x1b[0m")?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{Instrument, chart::StarPhrase};

    fn fm(bits: u8) -> FretMask {
        FretMask::from_raw(bits)
    }

    #[test]
    fn authored_phrases_charge_activate_and_expire_in_song_time() {
        let text = "[Song]\nResolution = 100\n[ExpertSingle]\n0 = S 2 101\n0 = N 0 0\n100 = N 0 0\n200 = S 2 1\n200 = N 0 0\n300 = N 0 0\n400 = N 0 0";
        let chart = crate::chart::parse_chart_text(text).unwrap();
        let (tempo, notes) =
            crate::chart::timeline(&chart.timing, &chart.tracks[&Instrument::Lead][3]);
        assert_eq!(
            notes.iter().map(|n| n.star).collect::<Vec<_>>(),
            [
                Some(StarPhrase {
                    id: 0,
                    is_last: false
                }),
                Some(StarPhrase {
                    id: 0,
                    is_last: true
                }),
                Some(StarPhrase {
                    id: 200,
                    is_last: true
                }),
                None,
                None
            ]
        );
        let mut g = Game::new(Mode::Standard, tempo.clone());
        for n in &notes[..3] {
            g.input(&notes, n.at, fm(1), true);
        }
        assert_eq!(g.power.percent(), 50);
        g.activate(1.);
        assert_eq!(g.multiplier(), 2);
        g.input(&notes, 1.5, fm(1), true);
        assert_eq!(g.score, 250);
        g.advance(&notes, 9.);
        assert!(!g.power.active());
        let mut missed = Game::new(Mode::Standard, tempo.clone());
        for n in &notes[1..3] {
            missed.input(&notes, n.at, fm(1), true);
        }
        assert_eq!(missed.power.percent(), 25);
        missed.activate(1.);
        assert!(!missed.power.active());
        let mut accuracy = Game::new(Mode::Accuracy, tempo);
        for n in &notes {
            accuracy.input(&notes, n.at, fm(1), true);
        }
        assert_eq!(accuracy.power.percent(), 0);
    }

    #[test]
    fn phrase_and_meter_are_visible_at_the_target_in_standard_only() {
        let notes = [
            Note {
                at: 1.,
                mask: fm(3),
                star: Some(StarPhrase {
                    id: 0,
                    is_last: true,
                }),
                visible_until: 1.,
                ..Default::default()
            },
            Note {
                at: 2.,
                mask: fm(4),
                kind: Kind::Hopo,
                star: Some(StarPhrase {
                    id: 1,
                    is_last: true,
                }),
                visible_until: 2.,
                ..Default::default()
            },
        ];
        let render = |g: &Game, now, columns, color| {
            let mut out = Vec::new();
            let mut scratch = BoardBuf::default();
            frame(
                &mut out,
                &mut scratch,
                &notes,
                now,
                "Expert",
                Some(PlayerHud {
                    game: g,
                    held: FretMask::EMPTY,
                    hint: "",
                    whammy: None,
                }),
                HighwayView {
                    color,
                    rows_per_second: 20,
                    columns,
                    height: 28,
                },
            )
            .unwrap();
            String::from_utf8(out).unwrap()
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
        g.input(&notes, 1., fm(3), true);
        let hopo = render(&g, 2., 96, true);
        assert!(hopo.contains("\x1b[1;94m⋆◇⋆\x1b[0m "));
        assert!(!hopo.contains(STAR_HEAD_INK));
        assert!(render(&g, 2., 96, false).contains("⋆◇⋆ "));
        g.input(&notes, 2., fm(4), true);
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
        let accuracy = Game::new(Mode::Accuracy, Default::default());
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
        .map(|(at, id, is_last)| Note {
            at,
            mask: fm(1),
            star: Some(StarPhrase { id, is_last }),
            visible_until: at,
            ..Default::default()
        });
        let mut g = Game::default();
        g.input(&notes, 1., fm(1), true);
        g.advance(&notes, 1.32);
        let mut buf = Vec::new();
        let mut scratch = BoardBuf::default();
        frame(
            &mut buf,
            &mut scratch,
            &notes,
            1.32,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: FretMask::EMPTY,
                hint: "",
                whammy: None,
            }),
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
        g.input(&notes, 1.5, fm(1), true);
        assert_eq!(g.power.percent(), 0);
        assert!(g.power.collect_progress(1.5).is_none());
        g.input(&notes, 1.7, fm(1), true);
        assert_eq!(g.power.percent(), 25);
        assert_eq!(g.power.collect_progress(1.7), Some(0.));
    }

    #[test]
    fn wide_panel_places_vertical_gauge_beside_colored_multiplier_with_aligned_borders() {
        for mode in [Mode::Standard, Mode::Accuracy] {
            let mut g = Game::new(mode, Default::default());
            g.streak = 20;
            g.best_combo = 42;
            g.score = 12345;
            let mut scratch = BoardBuf::default();
            for row in 1..=7 {
                let mut out = Vec::new();
                score_panel_row(&mut out, &mut scratch.panel_line, &g, row, 26, false).unwrap();
                assert_eq!(
                    scratch.panel_line.chars().count(),
                    19,
                    "mode {mode:?} row {row} misaligned: {:?}",
                    scratch.panel_line
                );
            }
        }
        let mut g = Game::default();
        g.streak = 20;
        let mut buf = Vec::new();
        let mut scratch = BoardBuf::default();
        frame(
            &mut buf,
            &mut scratch,
            &[],
            0.,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: FretMask::EMPTY,
                hint: "",
                whammy: None,
            }),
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
    fn open_bar_and_failed_chord_lanes_are_distinct() {
        let mut notes = [
            Note {
                at: 1.,
                mask: fm(128),
                visible_until: 1.,
                ..Default::default()
            },
            Note {
                at: 2.,
                mask: fm(3),
                visible_until: 3.,
                ..Default::default()
            },
        ];
        notes[1].set_end(0, 3.);
        notes[1].set_end(1, 3.);
        let render = |g: &Game, t: f64| {
            let mut out = Vec::new();
            let mut scratch = BoardBuf::default();
            frame(
                &mut out,
                &mut scratch,
                &notes,
                t,
                "Expert",
                Some(PlayerHud {
                    game: g,
                    held: FretMask::EMPTY,
                    hint: "",
                    whammy: None,
                }),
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
        g.input(&notes, 1., fm(0), true);
        assert!(render(&g, 1.05).contains("\x1b[91m[__]\x1b[0m"));
        assert!(render(&g, 1.10).contains("\x1b[91m[_] \x1b[0m"));
        g.input(&notes, 2., fm(3), true);
        g.input(&notes, 2.1, fm(1), false);
        assert!(render(&g, 2.2).contains("\x1b[92m ┃  \x1b[0m\x1b[90m ┆  "));
        let mut missed = Game::default();
        missed.advance(&notes, 2.2);
        assert!(render(&missed, 2.2).contains("\x1b[90m ┆  \x1b[0m\x1b[90m ┆  "));
    }

    #[test]
    fn preview_fills_terminal_height_without_scrolling_last_line() {
        for height in [24, 48] {
            let mut buf = Vec::new();
            let mut scratch = BoardBuf::default();
            frame(
                &mut buf,
                &mut scratch,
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
            mask: fm(6),
            ..Default::default()
        }];
        let mut game = Game::default();
        game.practice = true;
        game.input(&notes, 1., fm(2), true);
        game.input(&notes, 1.01, fm(0), false);
        let mut buf = Vec::new();
        feedback_rail(&mut buf, &game, 1.02, false).unwrap();
        assert!(
            String::from_utf8(buf)
                .unwrap()
                .contains("Expected red+yellow · held red")
        );
    }

    #[test]
    fn chord_arrives_at_hit_line_on_audio_time() {
        let mut buf = Vec::new();
        let mut scratch = BoardBuf::default();
        frame(
            &mut buf,
            &mut scratch,
            &[Note {
                at: 1.,
                mask: fm(3),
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
            mask: fm(mask),
            kind,
            visible_until: at,
            ..Default::default()
        });
        let mut buf = Vec::new();
        let mut scratch = BoardBuf::default();
        frame(
            &mut buf,
            &mut scratch,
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
        assert!(highway[DEFAULT_ROWS - 3].contains("│    ◀◆▶"));
        assert!(highway[DEFAULT_ROWS - 2].contains("│▄▄▄     "));
        assert!(highway[DEFAULT_ROWS - 1].contains("==▶ ▄▄▄ ▄▄▄"));
    }

    #[test]
    fn judgments_render_beneath_the_target_then_clear() {
        let notes = [1., 2.].map(|at| Note {
            at,
            mask: fm(5),
            visible_until: at,
            ..Default::default()
        });
        let mut game = Game::default();
        let rail = |game: &Game, now| {
            let mut buf = Vec::new();
            feedback_rail(&mut buf, game, now, false).unwrap();
            String::from_utf8(buf).unwrap()
        };
        game.input(&notes, 0.95, fm(5), true);
        assert!(rail(&game, 1.).contains("+   ─   +   ─   ─  HIT  50 ms EARLY"));
        assert!(!rail(&game, 1.5).contains("HIT"));
        game.advance(&notes, 2.11);
        assert!(rail(&game, 2.12).contains("x   ─   x   ─   ─  MISS"));
    }
}

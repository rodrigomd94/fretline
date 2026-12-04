//! Zero-allocation-per-frame ANSI highway, HUD, and co-op split renderer.
pub mod couch;

use std::{
    fmt::Write as _,
    io::{self, Write},
};

use crate::{
    game::{
        EffectKind, FretFlash, Game, Judgment, Kind, LaneEffect, Mode, MultEventKind, Note,
        RockChange,
    },
    instrument::FretMask,
    theme::Theme,
};

pub const DEFAULT_ROWS: usize = 14;
pub const DEFAULT_ROWS_PER_SECOND: u8 = 20;

fn phrase_ink(kind: Kind, theme: Theme) -> &'static str {
    match kind {
        Kind::Hopo => theme.star_hopo_ink(),
        Kind::Strum | Kind::Tap => theme.star_head_ink(),
    }
}

#[derive(Clone, Copy)]
pub struct HighwayView {
    pub color: bool,
    pub theme: Theme,
    pub rows_per_second: u8,
    pub columns: usize,
    pub height: usize,
    pub spectrum: Option<[u8; crate::mixer::SPECTRUM_BANDS]>,
}

#[derive(Clone, Copy)]
pub struct PlayerHud<'a> {
    pub game: &'a Game,
    pub held: FretMask,
    pub hint: &'a str,
    pub whammy: Option<u8>,
    pub pb_delta: Option<i64>,
}

#[derive(Clone, Copy)]
pub struct BoardLayout {
    pub color: bool,
    pub theme: Theme,
    pub rows_per_second: u8,
    pub count: usize,
    pub pad: usize,
    pub side: bool,
    pub columns: usize,
    pub spectrum: Option<[u8; crate::mixer::SPECTRUM_BANDS]>,
}

#[derive(Clone, Copy, Default)]
struct RowCell {
    mask: FretMask,
    kind: Kind,
    star: bool,
    upper: bool,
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

#[derive(Clone, Copy)]
enum PlumeStyle {
    WhiteHot,
    LaneBold,
    LaneBright,
    LaneDim,
    OpenHot,
    OpenDim,
}

/// Per-lane 4-cell Braille flame and shockwave sprites rendered in empty cells
/// above the hit line (`row` 1–2) strictly on HITS so upward energy always
/// contrasts with the sideways jolt + dark-crimson trough of a miss.
fn braille_plume(effect: LaneEffect, row: usize) -> Option<(&'static str, PlumeStyle)> {
    match (effect.kind, effect.open, effect.age_ms, row) {
        // Open-note hit: full-width shockwave rising across all 5 lanes.
        (EffectKind::Perfect, true, 0..45, 1) => Some(("⣤⣶⣶⣤", PlumeStyle::WhiteHot)),
        (EffectKind::Hit, true, 0..45, 1) => Some(("⣤⣶⣶⣤", PlumeStyle::OpenHot)),
        (EffectKind::Perfect | EffectKind::Hit, true, 45..100, 1) => {
            Some(("⠈⠉⠉⠁", PlumeStyle::OpenDim))
        }
        (EffectKind::Perfect | EffectKind::Hit, true, 45..100, 2) => {
            Some(("⠐⠒⠒⠂", PlumeStyle::OpenHot))
        }
        (EffectKind::Perfect | EffectKind::Hit, true, 100..160, 2) => {
            Some((" ⠂⠐ ", PlumeStyle::OpenDim))
        }
        // Fret hit: upward flame & ember plume in the hit lane(s).
        (EffectKind::Perfect, false, 0..45, 1) => Some(("⢀⣾⣷⡀", PlumeStyle::WhiteHot)),
        (EffectKind::Hit, false, 0..45, 1) => Some(("⢀⣾⣷⡀", PlumeStyle::LaneBold)),
        (EffectKind::Perfect | EffectKind::Hit, false, 0..45, 2) => {
            Some((" ⠁⠈ ", PlumeStyle::LaneBright))
        }
        (EffectKind::Perfect | EffectKind::Hit, false, 45..100, 1) => {
            Some(("⠈⠿⠿⠁", PlumeStyle::LaneBold))
        }
        (EffectKind::Perfect | EffectKind::Hit, false, 45..100, 2) => {
            Some(("⠐⠛⠛⠂", PlumeStyle::LaneBright))
        }
        (EffectKind::Perfect | EffectKind::Hit, false, 100..150, 1) => {
            Some((" ⠂⠐ ", PlumeStyle::LaneDim))
        }
        (EffectKind::Perfect | EffectKind::Hit, false, 100..150, 2) => {
            Some(("⠁⠐⠂⠈", PlumeStyle::LaneBright))
        }
        (EffectKind::Perfect | EffectKind::Hit, false, 150..190, 2) => {
            Some(("⠂  ⠁", PlumeStyle::LaneDim))
        }
        _ => None,
    }
}

/// Deterministic Braille spark burst beside the highway rails on 4x/8x or Star Power hits.
fn rail_sparks(
    player: Option<PlayerHud<'_>>,
    now: f64,
    row: usize,
) -> Option<(&'static str, &'static str)> {
    let g = player?.game;
    if !(1..=3).contains(&row) {
        return None;
    }
    if g.multiplier() < 4 && !g.power.active() && g.power.collect_progress(now).is_none() {
        return None;
    }
    let age = if let Some(p) = g
        .pulse(now)
        .filter(|p| matches!(p.judgment, Judgment::Hit(_)))
    {
        now - p.at
    } else {
        g.power.collect_progress(now)? * 0.24
    };
    if !(0.0..0.24).contains(&age) {
        return None;
    }
    let phase = (age * 16.0) as usize;
    match (phase, row) {
        (0, 1) => Some(("⢀⣿", "⣿⡀")),
        (0, 2) => Some((" ⠐", "⠂ ")),
        (1, 1) => Some(("⠂⠔", "⠢⠐")),
        (1, 2) => Some(("⢀⠂", "⠐⡀")),
        (2, 2) => Some(("⠁⠐", "⠂⠈")),
        (2, 3) => Some((" ⠁", "⠈ ")),
        (3, 3) => Some(("· ", " ·")),
        _ => None,
    }
}

/// Compact YARG-style centered early/late timing gauge beneath the highway.
fn timing_bar(
    out: &mut impl Write,
    game: &Game,
    now: f64,
    pad: usize,
    color: bool,
    stealth: bool,
) -> io::Result<()> {
    use Judgment::*;
    // Center the 15-cell gauge (`▕` + 13 track cells + `▏`) directly beneath the middle lane.
    write!(out, "{:indent$}", "", indent = pad + 7)?;
    let Some(p) = game.pulse(now) else {
        if color {
            out.write_all(b"\x1b[2m")?;
        }
        out.write_all(
            if stealth {
                "[······|······]"
            } else {
                "▕······│······▏"
            }
            .as_bytes(),
        )?;
        if color {
            out.write_all(b"\x1b[0m")?;
        }
        return writeln!(out, "\x1b[K");
    };

    let (marker_pos, marker_char, ink, hot_dot) = match p.judgment {
        Hit(ms) => {
            let pos = (((ms.clamp(-100, 100) as f64) / 100.0) * 6.0).round() as isize + 6;
            let pos = pos.clamp(0, 12) as usize;
            let on_time = ms.abs() <= 25;
            (
                pos,
                if stealth { '*' } else { '●' },
                if on_time { "\x1b[1;92m" } else { "\x1b[1;93m" },
                !stealth && ms.abs() <= 10,
            )
        }
        OutsideWindow(ms) => (
            if ms < 0 { 0 } else { 12 },
            if stealth { 'x' } else { '✗' },
            "\x1b[1;91m",
            false,
        ),
        Miss | WrongFrets(_) | ExtraStrum | Dropped => {
            (6, if stealth { 'x' } else { '✗' }, "\x1b[1;91m", false)
        }
    };

    if color {
        out.write_all(ink.as_bytes())?;
    }
    out.write_all(if stealth { b"[" } else { "▕".as_bytes() })?;
    for slot in 0..13 {
        if slot == marker_pos {
            if color && hot_dot {
                out.write_all(b"\x1b[1;97m")?;
            }
            let mut ch = [0u8; 4];
            out.write_all(marker_char.encode_utf8(&mut ch).as_bytes())?;
            if color && hot_dot {
                out.write_all(ink.as_bytes())?;
            }
        } else if slot == 6 {
            out.write_all(if stealth { b"|" } else { "│".as_bytes() })?;
        } else {
            out.write_all("·".as_bytes())?;
        }
    }
    out.write_all(if stealth { b"]  " } else { "▏  ".as_bytes() })?;
    match p.judgment {
        Hit(0) => out.write_all(if stealth { b"ok" } else { b"ON TIME" })?,
        Hit(ms) if ms.abs() <= 25 => {
            if stealth {
                write!(out, "ok {ms:+}ms")?;
            } else {
                write!(out, "ON TIME {ms:+}ms")?;
            }
        }
        Hit(ms) => write!(out, "{ms:+}ms {}", if ms < 0 { "EARLY" } else { "LATE" })?,
        Miss => out.write_all(b"MISS")?,
        OutsideWindow(ms) => write!(
            out,
            "{ms:+}ms TOO {}",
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
        theme,
        rows_per_second,
        columns,
        height,
        spectrum,
    } = view;
    // The board itself is 22 cells wide and begins after the four-cell target arrow.
    let pad = (columns.saturating_sub(22) / 2).saturating_sub(4);
    let side = player.is_some() && columns >= 80 && (height == 0 || height >= 18);
    let reserved = if let Some(p) = player {
        4 + usize::from(p.game.mode == Mode::Standard)
            + if side { 0 } else { 2 }
            + usize::from(p.whammy.is_some())
            + if p.game.practice {
                2 + usize::from(!side)
            } else {
                0
            }
    } else {
        5
    };
    let count = if height == 0 {
        DEFAULT_ROWS
    } else {
        height.saturating_sub(reserved).max(1)
    };
    if theme.is_stealth() {
        writeln!(
            out,
            "\x1b[Hhtop -d 16  ·  cargo build --release [{difficulty}]   {now:7.2}s\x1b[K"
        )?;
    } else {
        let mode = if player.is_some() { "PLAY" } else { "PREVIEW" };
        writeln!(
            out,
            "\x1b[HFRETLINE  /  {mode}  /  {difficulty}   {now:7.2}s\x1b[K"
        )?;
    }
    board(
        out,
        buf,
        notes,
        now,
        player,
        BoardLayout {
            color,
            theme,
            rows_per_second,
            count,
            pad,
            side,
            columns,
            spectrum,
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
        theme,
        rows_per_second,
        count,
        pad,
        side,
        columns,
        spectrum,
    } = layout;
    let seconds_per_row = 1. / f64::from(rows_per_second);
    buf.prepare(count);
    let first = notes.partition_point(|n| n.visible_until < now - seconds_per_row / 2.);
    let mut next_free = 0isize;
    let whammy_active = player.is_some_and(|p| p.whammy.unwrap_or(0) > 10);
    for (index, n) in notes.iter().enumerate().skip(first) {
        // Sub-row half-block quantization doubles vertical visual resolution (e.g. 40 steps/s at 20 rows/s).
        let half = ((n.at - now) * 2.0 / seconds_per_row).round() as isize;
        let raw_row = half.div_euclid(2);
        let mut row = raw_row;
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
            cell.upper = row == raw_row && (half & 1 != 0);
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
    let stealth = theme.is_stealth();
    let miss_age = if stealth {
        None
    } else {
        player.and_then(|p| p.game.miss_age_ms(now))
    };
    let miss_alert = miss_age.is_some();
    // Keep the highway horizontally anchored even on misses so incoming notes stay readable.
    const RAIL_GAP: usize = 4;
    const HIT_LEAD: usize = RAIL_GAP - 3;
    const SPARK_LEAD: usize = RAIL_GAP - 2;
    let blue =
        color && player.is_some_and(|p| p.game.mode == Mode::Standard && p.game.power.active());
    let (road, rail, reset) = if color && matches!(miss_age, Some(0..75)) {
        (
            if blue { theme.power_road() } else { "" },
            "\x1b[31m",
            "\x1b[0m",
        )
    } else if blue {
        (theme.power_road(), theme.power_rail(), "\x1b[0m")
    } else if color && !theme.rail_ink().is_empty() {
        ("", theme.rail_ink(), "\x1b[0m")
    } else {
        ("", "", "")
    };
    let miss_trough = if color && !stealth && matches!(miss_age, Some(0..85)) {
        "\x1b[48;5;52m"
    } else {
        ""
    };
    let header_bar = if stealth {
        "╭─C0──C1──C2──C3──C4─╮"
    } else {
        "╭─G───R───Y───B───O──╮"
    };
    writeln!(
        out,
        "{:pad$}{:RAIL_GAP$}{rail}{header_bar}{reset}\x1b[K",
        "", ""
    )?;
    let held = player.map_or(FretMask::EMPTY, |p| p.held);
    let whammy_depth = player.and_then(|p| p.whammy).unwrap_or(0);
    let whammy_tick = (now.max(0.) * 8.) as usize;
    let flame_phase = (now.max(0.) * 16.) as usize % 4;
    let lane_inks = theme.lane_inks();
    let labels = if stealth {
        ['0', '1', '2', '3', '4']
    } else {
        ['G', 'R', 'Y', 'B', 'O']
    };
    const PANEL_ROWS: usize = 13;
    let panel_top = count.saturating_sub(PANEL_ROWS) / 2;
    const VIS_ROWS: usize = 10;
    let show_vis = !stealth && spectrum.is_some() && columns >= pad + 48 && count >= VIS_ROWS;
    let vis_top = count.saturating_sub(VIS_ROWS) / 2;
    for i in (0..count).rev() {
        let cell = buf.rows[i];
        let row_road = if i == 0 && !miss_trough.is_empty() {
            miss_trough
        } else {
            road
        };
        let row_fg_reset = if !row_road.is_empty() {
            "\x1b[39;22m"
        } else {
            "\x1b[0m"
        };
        let sparks = if !stealth {
            rail_sparks(player, now, i)
        } else {
            None
        };
        let visual_row = count - 1 - i;
        if let Some(p) = player.filter(|_| side)
            && let Some(panel_row) = visual_row.checked_sub(panel_top)
        {
            score_panel_row(
                out,
                &mut buf.panel_line,
                p.game,
                p.pb_delta,
                now,
                panel_row,
                pad,
                color,
                stealth,
            )?;
        } else {
            write!(out, "{:pad$}", "")?;
        }
        if i == 0 {
            if stealth {
                write!(out, "{:HIT_LEAD$}{rail}>>> {reset}{row_road}", "")?;
            } else if miss_alert {
                if color {
                    write!(out, "{:HIT_LEAD$}\x1b[1;91m==✗ \x1b[0m{row_road}", "")?;
                } else {
                    write!(out, "{:HIT_LEAD$}==✗ {row_road}", "")?;
                }
            } else {
                write!(out, "{:HIT_LEAD$}{rail}==▶ {reset}{row_road}", "")?;
            }
        } else if let Some((left_spark, _)) = sparks {
            if color {
                write!(
                    out,
                    "{:SPARK_LEAD$}{}{left_spark}\x1b[0m{rail}│{reset}{row_road}",
                    "",
                    theme.particle_ink()
                )?;
            } else {
                write!(
                    out,
                    "{:SPARK_LEAD$}{left_spark}{rail}│{reset}{row_road}",
                    ""
                )?;
            }
        } else {
            write!(out, "{:RAIL_GAP$}{rail}│{reset}{row_road}", "")?;
        }
        if cell.mask.is_open() {
            if color {
                out.write_all(
                    if cell.star {
                        phrase_ink(cell.kind, theme)
                    } else {
                        theme.open_ink()
                    }
                    .as_bytes(),
                )?;
            }
            let bar = if stealth {
                "═══[sync]═══════════"
            } else {
                match (cell.kind, cell.star, cell.upper) {
                    (Kind::Strum, false, true) => "▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀▀",
                    (Kind::Strum, false, false) => "▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄",
                    (Kind::Hopo, false, true) => "⠉⠉⠉⠉⠉⠉⠉⠉⠘⠛⠃⠉⠉⠉⠉⠉⠉⠉⠉⠉",
                    (Kind::Hopo, false, false) => "⣀⣀⣀⣀⣀⣀⣀⣀⢠⣤⡄⣀⣀⣀⣀⣀⣀⣀⣀⣀",
                    (Kind::Tap, false, true) => "⠉⠉⠉⠉⠉⠉⠉⠉⠉✦✦⠉⠉⠉⠉⠉⠉⠉⠉⠉",
                    (Kind::Tap, false, false) => "⣀⣀⣀⣀⣀⣀⣀⣀⣀✦✦⣀⣀⣀⣀⣀⣀⣀⣀⣀",
                    (Kind::Strum, true, true) => "▀▀▀▀▀▀▀▀▀★▀▀▀▀▀▀▀▀▀▀",
                    (Kind::Strum, true, false) => "▄▄▄▄▄▄▄▄▄★▄▄▄▄▄▄▄▄▄▄",
                    (Kind::Hopo, true, true) => "⠉⠉⠉⠉⠉⠉⠉⠉⠘◇⠃⠉⠉⠉⠉⠉⠉⠉⠉⠉",
                    (Kind::Hopo, true, false) => "⣀⣀⣀⣀⣀⣀⣀⣀⢠◇⡄⣀⣀⣀⣀⣀⣀⣀⣀⣀",
                    (Kind::Tap, true, true) => "⠉⠉⠉⠉⠉⠉⠉⠉✦★✦⠉⠉⠉⠉⠉⠉⠉⠉⠉",
                    (Kind::Tap, true, false) => "⣀⣀⣀⣀⣀⣀⣀⣀✦★✦⣀⣀⣀⣀⣀⣀⣀⣀⣀",
                }
            };
            out.write_all(bar.as_bytes())?;
            if color {
                out.write_all(b"\x1b[0m")?;
            }
        } else {
            for (lane, (label, ink)) in labels.iter().zip(lane_inks.iter()).enumerate() {
                let has_head = cell.mask.contains_lane(lane);
                let has_tail = cell.tails.contains_lane_or_open(lane);
                // Keep approaching heads and sustained lanes legible, even during a flash.
                if i == 0
                    && !has_head
                    && !has_tail
                    && let Some(FretFlash { hit, bright }) =
                        player.and_then(|p| p.game.fret_flash(lane, now))
                {
                    let perfect_impact = !stealth
                        && player
                            .and_then(|p| p.game.lane_effect(lane, now))
                            .is_some_and(|e| e.kind == EffectKind::Perfect && e.age_ms < 40);
                    if color {
                        if perfect_impact {
                            out.write_all(b"\x1b[1;97m")?;
                        } else if hit {
                            write!(out, "\x1b[{ink}m")?;
                        } else {
                            out.write_all(b"\x1b[1;91m")?;
                        }
                    }
                    out.write_all(
                        if perfect_impact {
                            "[▓▓]"
                        } else {
                            match (hit, bright) {
                                (true, true) => "[__]",
                                (true, false) => "[_] ",
                                (false, true) => "╳╳╳ ",
                                (false, false) => " ×  ",
                            }
                        }
                        .as_bytes(),
                    )?;
                    if color {
                        out.write_all(row_fg_reset.as_bytes())?;
                    }
                    continue;
                }
                if i != 0 && !has_head && !has_tail {
                    if !stealth
                        && matches!(i, 1 | 2)
                        && let Some(effect) = player.and_then(|p| p.game.lane_effect(lane, now))
                        && let Some((sprite, style)) = braille_plume(effect, i)
                    {
                        if color {
                            match style {
                                PlumeStyle::WhiteHot => out.write_all(b"\x1b[1;97m")?,
                                PlumeStyle::LaneBold => write!(out, "\x1b[1;{ink}m")?,
                                PlumeStyle::LaneBright => write!(out, "\x1b[{ink}m")?,
                                PlumeStyle::LaneDim => write!(out, "\x1b[2;{ink}m")?,
                                PlumeStyle::OpenHot => {
                                    out.write_all(theme.open_ink().as_bytes())?
                                }
                                PlumeStyle::OpenDim => {
                                    out.write_all(b"\x1b[2m")?;
                                    out.write_all(theme.open_tail_ink().as_bytes())?;
                                }
                            }
                        }
                        out.write_all(sprite.as_bytes())?;
                        if color {
                            out.write_all(row_fg_reset.as_bytes())?;
                        }
                    } else {
                        out.write_all(b"    ")?;
                    }
                    continue;
                }
                let star_bg = has_head && cell.star && !matches!(cell.kind, Kind::Hopo);
                if color {
                    if has_head && cell.star {
                        out.write_all(phrase_ink(cell.kind, theme).as_bytes())?;
                    } else if has_head {
                        write!(out, "\x1b[1;{ink}m")?;
                    } else if has_tail && !cell.live.contains_lane_or_open(lane) {
                        out.write_all(b"\x1b[90m")?;
                    } else if cell.tails.is_open() {
                        out.write_all(theme.open_tail_ink().as_bytes())?;
                    } else if has_tail || i == 0 {
                        write!(out, "\x1b[{ink}m")?;
                    } else {
                        out.write_all(b"\x1b[2m")?;
                    }
                }
                if has_head {
                    if !stealth && !cell.star && cell.kind == Kind::Hopo && color {
                        // White-core glowing HOPO pill matching half-block vertical steps.
                        let (l, c, r) = if cell.upper {
                            ("⠘", "⠛", "⠃ ")
                        } else {
                            ("⢠", "⣤", "⡄ ")
                        };
                        write!(out, "{l}\x1b[1;97m{c}\x1b[1;{ink}m{r}")?;
                    } else {
                        let glyph = if stealth {
                            match (cell.kind, cell.star, cell.upper) {
                                (Kind::Strum, false, true) => "░░░ ",
                                (Kind::Strum, false, false) => "▓▓▓ ",
                                (Kind::Hopo, false, _) => " ok ",
                                (Kind::Tap, false, _) => "0x1 ",
                                (Kind::Strum, true, _) => "OPT",
                                (Kind::Hopo, true, _) => "ok*",
                                (Kind::Tap, true, _) => "0x*",
                            }
                        } else {
                            match (cell.kind, cell.star, cell.upper) {
                                (Kind::Strum, false, true) => "▀▀▀ ",
                                (Kind::Strum, false, false) => "▄▄▄ ",
                                (Kind::Hopo, false, true) => "⠘⠛⠃ ",
                                (Kind::Hopo, false, false) => "⢠⣤⡄ ",
                                (Kind::Tap, false, true) => "⠉✦⠉ ",
                                (Kind::Tap, false, false) => "⣀✦⣀ ",
                                (Kind::Strum, true, true) => "▀★▀",
                                (Kind::Strum, true, false) => "▄★▄",
                                (Kind::Hopo, true, true) => "⠘◇⠃",
                                (Kind::Hopo, true, false) => "⢠◇⡄",
                                (Kind::Tap, true, true) => "⠉★⠉",
                                (Kind::Tap, true, false) => "⣀★⣀",
                            }
                        };
                        out.write_all(glyph.as_bytes())?;
                    }
                    if cell.star {
                        if color {
                            if star_bg {
                                write!(out, "\x1b[0m{row_road}")?;
                            } else {
                                out.write_all(row_fg_reset.as_bytes())?;
                            }
                        }
                        out.write_all(b" ")?;
                        continue;
                    }
                } else if has_tail {
                    let is_live = cell.live.contains_lane_or_open(lane);
                    let hold_collar = i == 0
                        && is_live
                        && !stealth
                        && player.is_some_and(|p| p.game.is_holding_lane(lane));
                    if hold_collar {
                        let bent_now = cell.bent.contains_lane_or_open(lane);
                        if color && bent_now && flame_phase.is_multiple_of(2) {
                            out.write_all(b"\x1b[1;97m")?;
                        } else if color {
                            write!(out, "\x1b[1;{ink}m")?;
                        }
                        let collar = if bent_now {
                            ["⣿┃⣿ ", "⣾┃⣷ ", "⠐┃⠂ ", "⣤┃⣤ "][flame_phase]
                        } else {
                            ["⠐┃⠂ ", "⢀┃⡀ ", "⠈┃⠁ ", "⠠┃⠄ "][flame_phase]
                        };
                        out.write_all(collar.as_bytes())?;
                    } else {
                        out.write_all(
                            if !is_live {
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
                    }
                } else if i == 0 && held.contains_lane(lane) {
                    write!(out, "({label}) ")?;
                } else {
                    out.write_all(b"[_] ")?;
                }
                if color {
                    out.write_all(row_fg_reset.as_bytes())?;
                }
            }
        }
        if color && !row_road.is_empty() {
            out.write_all(b"\x1b[0m")?;
        }
        write!(out, "{reset}{rail}")?;
        let mut right_used = 1usize;
        if i == 0 {
            right_used = 3;
            if stealth {
                out.write_all("◀ 100%".as_bytes())?;
            } else if miss_alert {
                if color {
                    out.write_all("\x1b[1;91m✗==\x1b[0m".as_bytes())?;
                } else {
                    out.write_all("✗==".as_bytes())?;
                }
            } else {
                out.write_all("◀==".as_bytes())?;
            }
        } else if let Some((_, right_spark)) = sparks {
            right_used = 3;
            if color {
                write!(out, "│{reset}{}{right_spark}\x1b[0m", theme.particle_ink())?;
            } else {
                write!(out, "│{right_spark}")?;
            }
        } else {
            out.write_all("│".as_bytes())?;
        }
        if show_vis
            && let Some(bands) = spectrum
            && let Some(vis_row) = visual_row.checked_sub(vis_top)
            && vis_row < VIS_ROWS
        {
            let gap = 5usize.saturating_sub(right_used);
            write!(out, "{reset}{:gap$}", "")?;
            write_spectrum_row(out, bands, vis_row, color, theme)?;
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
    let HighwayView {
        color,
        theme,
        columns,
        ..
    } = view;
    let stealth = theme.is_stealth();
    if let Some(PlayerHud {
        game: g,
        hint,
        whammy,
        ..
    }) = player
    {
        if g.mode == Mode::Standard {
            star_meter(out, g, now, columns, color, stealth)?;
        }
        timing_bar(out, g, now, pad, color, stealth)?;
        if !side {
            write_compact_rock(out, g, now, color, stealth)?;
            write_compact_score(out, g, player.and_then(|p| p.pb_delta), now, color, stealth)?;
        }
        if let Some(w) = whammy {
            let bars = usize::from(w).div_ceil(10);
            out.write_all(b"Whammy [")?;
            write_repeat(out, "█", bars)?;
            write_repeat(out, "─", 10 - bars)?;
            writeln!(out, "] {w:3}%\x1b[K")?;
        }
        if g.practice {
            if !side {
                writeln!(
                    out,
                    "Hits {}   Misses {}   Holds {} / {} dropped\x1b[K",
                    g.hits, g.misses, g.completed, g.dropped
                )?;
            }
            writeln!(out, "{}\x1b[K", g.strums)?;
            if stealth {
                writeln!(out, "▓▓▓ sync   ok link   0x1 opt   ┃ hold\x1b[K")?;
            } else {
                writeln!(out, "▄▄▄ strum   ⢠⣤⡄ hammer/pull   ⣀✦⣀ tap   ┃ hold\x1b[K")?;
            }
        }
        if color {
            out.write_all(b"\x1b[2m")?;
        }
        if !hint.is_empty() && (columns == 0 || columns >= hint.chars().count() + 26) {
            write!(out, "{hint}  ·  P/Esc: pause  ·  ^C: quit")?;
        } else if !hint.is_empty() && columns >= 64 {
            out.write_all(
                "A–G: frets  ·  Space: strum  ·  P/Esc: pause  ·  Ctrl+C: quit".as_bytes(),
            )?;
        } else {
            out.write_all("Start/P/Esc: pause  ·  Ctrl+C: quit".as_bytes())?;
        }
        if color {
            out.write_all(b"\x1b[0m")?;
        }
        out.write_all(b"\x1b[K")?;
    } else {
        writeln!(out, "Watch only. Use 'play' for guitar input.\x1b[K")?;
        if stealth {
            write!(
                out,
                "▓▓▓ sync   ok link   0x1 opt   ┃ hold\x1b[K\nCtrl+C: quit\x1b[K"
            )?;
        } else {
            write!(
                out,
                "▄▄▄ strum   ⢠⣤⡄ hammer/pull   ⣀✦⣀ tap   ┃ hold\x1b[K\nCtrl+C: quit\x1b[K"
            )?;
        }
    }
    out.write_all(b"\x1b[J")?;
    out.flush()
}

fn write_compact_rock(
    out: &mut impl Write,
    g: &Game,
    now: f64,
    color: bool,
    stealth: bool,
) -> io::Result<()> {
    let rock = g.rock.percent();
    let sub = (usize::from(rock) * 80 + 50) / 100;
    let danger = rock <= 25;
    let hype = rock >= 95 && !stealth;
    let rock_ev = g.rock.change(now);
    let beat_hi = ((now.max(0.0) * 4.0) as usize).is_multiple_of(2);
    let (state, ink) = if matches!(rock_ev, Some((RockChange::Down, _))) && !stealth {
        (if danger { "!DANGER!" } else { "Steady" }, "\x1b[1;91m")
    } else if danger {
        (
            if beat_hi && !stealth {
                "!DANGER!"
            } else {
                "DANGER"
            },
            if beat_hi || stealth {
                "\x1b[1;91m"
            } else {
                "\x1b[2;31m"
            },
        )
    } else if hype {
        ("✦HYPE✦", if beat_hi { "\x1b[1;92m" } else { "\x1b[1;96m" })
    } else if rock <= 59 {
        ("Steady", "\x1b[93m")
    } else {
        ("Strong", "\x1b[92m")
    };
    if color {
        out.write_all(ink.as_bytes())?;
    }
    out.write_all(if stealth { b"MEM  [" } else { b"ROCK [" })?;
    let glyphs = ["·", "▏", "▎", "▍", "▌", "▋", "▊", "▉", "█"];
    let tip = sub.saturating_sub(1) / 8;
    let tip_flash =
        !stealth && sub > 0 && matches!(rock_ev, Some((RockChange::Up, age)) if age < 140);
    for cell in 0..10 {
        let level = sub.saturating_sub(cell * 8).min(8);
        if color && tip_flash && cell == tip {
            out.write_all(b"\x1b[1;97m")?;
        }
        out.write_all(glyphs[level].as_bytes())?;
        if color && tip_flash && cell == tip {
            out.write_all(ink.as_bytes())?;
        }
    }
    let arrow = match (rock_ev, stealth) {
        (Some((RockChange::Up, _)), false) => "▲",
        (Some((RockChange::Down, _)), false) => "▼",
        _ => " ",
    };
    write!(out, "] {rock:3}%{arrow} {state}")?;
    if !g.fail_enabled || g.practice {
        out.write_all(" · No fail".as_bytes())?;
    }
    if color {
        out.write_all(b"\x1b[0m")?;
    }
    writeln!(out, "\x1b[K")
}

fn write_compact_score(
    out: &mut impl Write,
    g: &Game,
    pb_delta: Option<i64>,
    now: f64,
    color: bool,
    stealth: bool,
) -> io::Result<()> {
    if g.mode == Mode::Accuracy {
        write!(
            out,
            "TIMING {:6.2}%   SCORE {}   BEST {}",
            g.timing_percent(),
            g.score,
            g.best_combo
        )?;
        if let Some(delta) = pb_delta
            && !g.practice
        {
            write!(out, "   PB {:+}", delta)?;
        }
        return writeln!(out, "\x1b[K");
    }
    let mult = g.multiplier();
    let mult_ev = g.mult_event(now);
    let beat_hi = ((now.max(0.0) * 4.0) as usize).is_multiple_of(2);
    let (badge_ink, left, right) = match (mult_ev, stealth) {
        (Some((MultEventKind::Up, age)), false) if age < 140 => ("\x1b[1;97m", "✦", "✦"),
        (Some((MultEventKind::Up, _)), false) => (tier_color(mult), "⠐", "⠂"),
        (Some((MultEventKind::Down, _)), false) => ("\x1b[1;91m", "✗", " "),
        _ if g.power.active() && !stealth => {
            (if beat_hi { "\x1b[1;96m" } else { "\x1b[1;97m" }, "★", " ")
        }
        _ if g.streak >= 30 && !stealth => (tier_color(mult), "✦", " "),
        _ => (tier_color(mult), " ", " "),
    };
    write!(out, "SCORE {:>7}   ", g.score)?;
    if color {
        out.write_all(badge_ink.as_bytes())?;
    }
    write!(out, "{left}×{mult}{right}")?;
    if color {
        out.write_all(b"\x1b[0m")?;
    }
    write!(out, "  COMBO {}   BEST {}", g.streak, g.best_combo)?;
    if let Some(delta) = pb_delta
        && !g.practice
    {
        if color {
            out.write_all(if delta >= 0 {
                b"  \x1b[1;92m"
            } else {
                b"  \x1b[93m"
            })?;
        } else {
            out.write_all(b"  ")?;
        }
        write!(out, "PB {delta:+}")?;
        if color {
            out.write_all(b"\x1b[0m")?;
        }
    }
    if let Some((MultEventKind::Milestone(n), _)) = mult_ev
        && !stealth
    {
        if color {
            out.write_all(b"   \x1b[1;93m")?;
        } else {
            out.write_all(b"   ")?;
        }
        write!(out, "★ {n} STREAK!")?;
        if color {
            out.write_all(b"\x1b[0m")?;
        }
    }
    writeln!(out, "\x1b[K")
}

// Each section is one phrase; the double divider is the activation threshold.
fn star_meter(
    out: &mut impl Write,
    g: &Game,
    now: f64,
    columns: usize,
    color: bool,
    stealth: bool,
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
    let label = if stealth {
        "TURBO BUS  "
    } else {
        "STAR POWER "
    };
    write!(out, "{:pad$}{label}", "")?;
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

/// Render one row (0..10) of the 17-column live 8-band audio spectrum/VU panel on the right side.
fn write_spectrum_row(
    out: &mut impl Write,
    bands: [u8; crate::mixer::SPECTRUM_BANDS],
    row: usize,
    color: bool,
    theme: Theme,
) -> io::Result<()> {
    let border = if color { theme.power_rail() } else { "" };
    let reset = if color { "\x1b[0m" } else { "" };
    match row {
        0 => write!(out, "{border}╭─ AUDIO EQ ────╮{reset}"),
        9 => write!(out, "{border}╰───────────────╯{reset}"),
        1..=8 => {
            // cell = 7 at top (row 1), 0 at bottom (row 8); 8 cells * 8 substeps = 64 levels.
            let cell = 8 - row;
            let bar_ink = if !color {
                ""
            } else if cell >= 6 {
                "\x1b[1;97m"
            } else if cell >= 4 {
                theme.particle_ink()
            } else {
                theme.power_rail()
            };
            let glyphs = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"];
            write!(out, "{border}│{reset}{bar_ink}")?;
            for (idx, &pct) in bands.iter().enumerate() {
                if idx > 0 {
                    out.write_all(b" ")?;
                }
                let sub = (usize::from(pct) * 64 + 50) / 100;
                let level = sub.saturating_sub(cell * 8).min(8);
                out.write_all(glyphs[level].as_bytes())?;
            }
            write!(out, "{reset}{border}│{reset}")
        }
        _ => Ok(()),
    }
}

#[allow(clippy::too_many_arguments)]
fn score_panel_row(
    out: &mut impl Write,
    text: &mut String,
    g: &Game,
    pb_delta: Option<i64>,
    now: f64,
    row: usize,
    pad: usize,
    color: bool,
    stealth: bool,
) -> io::Result<()> {
    text.clear();
    let mult = g.multiplier();
    let mult_ev = g.mult_event(now);
    let beat_hi = ((now.max(0.0) * 4.0) as usize).is_multiple_of(2);
    let aura_phase = (now.max(0.0) * 6.0) as usize % 4;
    let bar_wave = (now.max(0.0) * if g.power.active() { 12.0 } else { 8.0 }) as usize % 10;
    let is_milestone = !stealth && matches!(mult_ev, Some((MultEventKind::Milestone(_), _)));
    let is_break = !stealth && matches!(mult_ev, Some((MultEventKind::Down, _)));

    // Every bordered box row is strictly 19 display columns wide.
    match row {
        0 if g.practice || !g.fail_enabled => text.push_str("  No fail"),
        1 if g.practice && !stealth => text.push_str("╭─ ↺ PRACTICE ────╮"),
        1 if g.mode == Mode::Accuracy => text.push_str("╭─ ACCURACY ──────╮"),
        1 => {
            if let Some((MultEventKind::Milestone(n), _)) = mult_ev
                && !stealth
            {
                let mut label = String::new();
                let _ = write!(label, "★ {n} STREAK");
                let used = label.chars().count().min(13);
                text.push_str("╭─ ");
                for ch in label.chars().take(used) {
                    text.push(ch);
                }
                text.push(' ');
                for _ in 0..(14usize.saturating_sub(used)) {
                    text.push('─');
                }
                text.push('╮');
            } else if g.power.active() && !stealth {
                text.push_str("╭─ ★ STAR POWER ──╮");
            } else {
                text.push_str("╭─ SCORE ─────────╮");
            }
        }
        2 => {
            let _ = write!(text, "│ {:>15} │", g.score);
        }
        3 => text.push_str("├─────────────────┤"),
        4 if g.mode == Mode::Accuracy => {
            let _ = write!(text, "│ {:>11.2}%    │", g.timing_percent());
        }
        4 => match (mult_ev, stealth) {
            (Some((MultEventKind::Up, age)), false) if age < 140 => {
                let _ = write!(text, "│ ✦×{mult}✦ {:>4} combo │", g.streak);
            }
            (Some((MultEventKind::Up, _)), false) => {
                let _ = write!(text, "│ ⠐×{mult}⠂ {:>4} combo │", g.streak);
            }
            (Some((MultEventKind::Down, _)), false) => {
                let _ = write!(text, "│ ✗×{mult}  {:>4} BREAK │", g.streak);
            }
            _ if g.power.active() && !stealth => {
                let _ = write!(text, "│ ★×{mult}  {:>4} combo │", g.streak);
            }
            _ if g.streak >= 30 && !stealth => {
                let (l, r) = [("⢀", "⡀"), ("⠐", "⠂"), ("⠈", "⠁"), ("⠠", "⠄")][aura_phase];
                let _ = write!(text, "│ {l}×{mult}{r} {:>4} combo │", g.streak);
            }
            _ => {
                let _ = write!(text, "│  ×{mult}  {:>4} combo │", g.streak);
            }
        },
        5 if g.mode == Mode::Accuracy => {
            let _ = write!(text, "│ Combo {:>9} │", g.streak);
        }
        5 => {
            text.push_str("│   ");
            if is_break {
                text.push_str("┄┄┄┄┄┄┄┄┄┄");
            } else if (g.streak >= 30 || g.power.active()) && !stealth {
                let fill = if g.streak >= 30 { 10 } else { g.streak % 10 };
                for idx in 0..10 {
                    if idx < fill {
                        text.push(if idx == bar_wave { '✦' } else { '━' });
                    } else {
                        text.push('┄');
                    }
                }
            } else {
                let fill = if g.streak >= 30 { 10 } else { g.streak % 10 };
                for _ in 0..fill {
                    text.push('━');
                }
                for _ in 0..(10 - fill) {
                    text.push('┄');
                }
            }
            text.push_str("    │");
        }
        6 => {
            let _ = write!(text, "│ Best {:>10} │", g.best_combo);
        }
        7 => text.push_str("╰─────────────────╯"),
        9 if g.practice => {
            let _ = write!(text, "  Hits     {}", g.hits);
        }
        10 if g.practice => {
            let _ = write!(text, "  Misses   {}", g.misses);
        }
        11 if g.practice => {
            let _ = write!(text, "  Held     {}", g.completed);
        }
        12 if g.practice => {
            let _ = write!(text, "  Dropped  {}", g.dropped);
        }
        9 => {
            if let Some(acc) = g.note_accuracy() {
                let _ = write!(text, "  Acc   {acc:>5.1}%");
            }
        }
        10 => {
            if g.misses > 0 {
                let _ = write!(text, "  Misses  {}", g.misses);
            } else if g.hits >= 10 && g.streak == g.hits && !stealth {
                text.push_str("  ★ FC");
            }
        }
        11 => {
            if let Some(delta) = pb_delta {
                let sign = if delta >= 0 { '+' } else { '-' };
                let mag = crate::results::format_commas(delta.unsigned_abs());
                let _ = write!(text, "  PB {sign}{mag}");
            }
        }
        _ => {}
    }

    let gutter = pad.saturating_sub(25);
    let width = pad - gutter - 6;
    write!(out, "{:gutter$}", "")?;

    // Smooth 80-substep vertical eighth-block rock gauge with hit lift, miss recoil, danger heartbeat, and hype glow.
    let rock = g.rock.percent();
    let sub = (usize::from(rock) * 80 + 50) / 100;
    let danger = rock <= 25;
    let hype = rock >= 95 && !stealth;
    let rock_ev = g.rock.change(now);
    let rock_ink = if matches!(rock_ev, Some((RockChange::Down, _))) && !stealth {
        "\x1b[1;91m"
    } else if danger {
        if beat_hi || stealth {
            "\x1b[1;91m"
        } else {
            "\x1b[2;31m"
        }
    } else if hype {
        if beat_hi { "\x1b[1;92m" } else { "\x1b[1;96m" }
    } else if rock <= 59 {
        "\x1b[93m"
    } else {
        "\x1b[92m"
    };
    let top_row = if sub == 0 { 0 } else { 11 - sub.div_ceil(8) };
    let tip_flash = !stealth && matches!(rock_ev, Some((RockChange::Up, age)) if age < 140);

    if color {
        out.write_all(rock_ink.as_bytes())?;
    }
    match row {
        0 => {
            let label = if stealth {
                " MEM  "
            } else if hype {
                ["⢀ROCK⡀", "⠐ROCK⠂", "⠈ROCK⠁", "⠠ROCK⠄"][aura_phase]
            } else {
                " ROCK "
            };
            out.write_all(label.as_bytes())?;
        }
        1..=10 => {
            let cell = 10 - row;
            let level = sub.saturating_sub(cell * 8).min(8);
            let glyph = [" ", "▁", "▂", "▃", "▄", "▅", "▆", "▇", "█"][level];
            out.write_all(" │".as_bytes())?;
            if color && tip_flash && row == top_row {
                out.write_all(b"\x1b[1;97m")?;
                out.write_all(glyph.as_bytes())?;
                out.write_all(rock_ink.as_bytes())?;
            } else {
                out.write_all(glyph.as_bytes())?;
            }
            out.write_all("│  ".as_bytes())?;
        }
        11 => match (rock_ev, stealth) {
            (Some((RockChange::Up, _)), false) => write!(out, "{rock:>3}%▲ ")?,
            (Some((RockChange::Down, _)), false) => write!(out, "{rock:>3}%▼ ")?,
            _ => write!(out, "{rock:>3}%  ")?,
        },
        12 if danger => {
            out.write_all(if beat_hi && !stealth {
                b"!LOW! "
            } else {
                b" LOW! "
            })?;
        }
        12 if hype => out.write_all("✦MAX✦ ".as_bytes())?,
        _ => out.write_all(b"      ")?,
    }
    if color {
        out.write_all(b"\x1b[0m")?;
    }

    let box_ink = if !color {
        ""
    } else if row == 1 && (is_milestone || (g.practice && !stealth)) {
        "\x1b[1;93m"
    } else if row == 1 && g.power.active() && !stealth {
        "\x1b[1;96m"
    } else if row == 2 {
        if is_milestone {
            "\x1b[1;97m"
        } else {
            "\x1b[1;96m"
        }
    } else if matches!(row, 4 | 5) && g.mode == Mode::Standard {
        match (mult_ev, stealth) {
            (Some((MultEventKind::Up, age)), false) if age < 140 => "\x1b[1;97m",
            (Some((MultEventKind::Down, _)), false) => "\x1b[1;91m",
            _ if g.power.active() && !stealth => {
                if beat_hi {
                    "\x1b[1;96m"
                } else {
                    "\x1b[1;97m"
                }
            }
            _ => tier_color(mult),
        }
    } else if matches!(row, 4 | 5) {
        "\x1b[1;96m"
    } else if row == 10 && !g.practice && g.misses == 0 && g.hits >= 10 && g.streak == g.hits {
        "\x1b[1;93m"
    } else if row == 11 && !g.practice {
        match pb_delta {
            Some(d) if d >= 0 => "\x1b[1;92m",
            Some(_) => "\x1b[93m",
            None => "",
        }
    } else {
        ""
    };
    if !box_ink.is_empty() {
        out.write_all(box_ink.as_bytes())?;
    }
    write!(out, "{text:<width$.width$}")?;
    if !box_ink.is_empty() {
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

    fn default_view(color: bool, columns: usize, height: usize) -> HighwayView {
        HighwayView {
            color,
            theme: Theme::Default,
            rows_per_second: DEFAULT_ROWS_PER_SECOND,
            columns,
            height,
            spectrum: None,
        }
    }

    #[test]
    fn braille_hit_flames_sustain_collar_open_shockwave_and_miss_shatter_render() {
        let mut sustain_note = Note {
            at: 2.0,
            mask: fm(1),
            visible_until: 3.0,
            ..Default::default()
        };
        sustain_note.set_end(0, 3.0);
        let notes = [
            Note {
                at: 1.0,
                mask: fm(2),
                visible_until: 1.0,
                ..Default::default()
            },
            sustain_note,
            Note {
                at: 4.0,
                mask: fm(128),
                visible_until: 4.0,
                ..Default::default()
            },
            Note {
                at: 5.0,
                mask: fm(4),
                visible_until: 5.0,
                ..Default::default()
            },
        ];
        let render = |g: &Game, now, whammy, color| {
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
                    held: fm(1),
                    hint: "",
                    whammy,
                    pb_delta: None,
                }),
                default_view(color, 96, 28),
            )
            .unwrap();
            String::from_utf8(out).unwrap()
        };

        let mut g = Game::default();
        // ON TIME hit on Red (0 ms error) -> white-hot receptor + Braille flame plume.
        g.input(&notes, 1.0, fm(2), true);
        let impact = render(&g, 1.02, None, true);
        assert!(impact.contains("\x1b[1;97m[▓▓]") && impact.contains("⢀⣾⣷⡀"));
        let plume = render(&g, 1.07, None, false);
        assert!(plume.contains("⠈⠿⠿⠁") && plume.contains("⠐⠛⠛⠂"));

        // Held sustain on Green -> crackling Braille flame collar at hit line.
        g.input(&notes, 2.0, fm(1), true);
        let hold_frame = render(&g, 2.25, Some(80), false);
        assert!(
            hold_frame.contains("⣿┃⣿ ")
                || hold_frame.contains("⣾┃⣷ ")
                || hold_frame.contains("⠐┃⠂ ")
                || hold_frame.contains("⣤┃⣤ ")
        );
        g.advance(&notes, 3.1);

        // Open-note hit -> full-width shockwave.
        g.input(&notes, 4.0, fm(0), true);
        assert!(render(&g, 4.02, None, false).contains("⣤⣶⣶⣤"));
        assert!(render(&g, 4.07, None, false).contains("⠐⠒⠒⠂"));

        // Miss -> steady highway alignment (no horizontal shake), crimson rail + dark-red hit trough, and NO upward Braille particles.
        g.advance(&notes, 5.12);
        let on_miss = render(&g, 5.14, None, true);
        assert!(
            on_miss.contains(" \x1b[1;91m==✗ ")
                && on_miss.contains("\x1b[48;5;52m")
                && on_miss.contains("    \x1b[31m╭─G")
                && !on_miss.contains("⠔⠑⠢⠊")
        );
        let settled = render(&g, 5.17, None, true);
        assert!(settled.contains("\x1b[48;5;52m") && settled.contains(" \x1b[1;91m==✗ "));
    }

    #[test]
    fn subrow_half_blocks_alternate_between_upper_and_lower_positions() {
        let notes = [
            Note {
                at: 1.075, // 1.5 rows ahead of 1.0 at 20 rows/s => row 1 upper half
                mask: fm(1),
                visible_until: 1.075,
                ..Default::default()
            },
            Note {
                at: 1.125, // 2.5 rows ahead of 1.0 => row 2 upper half (HOPO)
                mask: fm(2),
                kind: Kind::Hopo,
                visible_until: 1.125,
                ..Default::default()
            },
        ];
        let mut out = Vec::new();
        let mut scratch = BoardBuf::default();
        frame(
            &mut out,
            &mut scratch,
            &notes,
            1.0,
            "Expert",
            None,
            default_view(false, 0, 0),
        )
        .unwrap();
        let upper = String::from_utf8(out).unwrap();
        assert!(upper.contains("│▀▀▀ "));
        assert!(upper.contains("│    ⠘⠛⠃ "));

        let mut out = Vec::new();
        frame(
            &mut out,
            &mut scratch,
            &notes,
            1.025, // 1.0 and 2.0 rows ahead => lower half
            "Expert",
            None,
            default_view(false, 0, 0),
        )
        .unwrap();
        let lower = String::from_utf8(out).unwrap();
        assert!(lower.contains("│▄▄▄ "));
        assert!(lower.contains("│    ⢠⣤⡄ "));
    }

    #[test]
    fn combo_sparks_appear_on_high_multiplier_hits_and_stealth_theme_renders() {
        let notes = [Note {
            at: 1.0,
            mask: fm(1),
            visible_until: 1.0,
            ..Default::default()
        }];
        let mut g = Game::default();
        g.streak = 30; // 4x multiplier
        g.input(&notes, 1.0, fm(1), true);
        let mut out = Vec::new();
        let mut scratch = BoardBuf::default();
        frame(
            &mut out,
            &mut scratch,
            &notes,
            1.02,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: fm(1),
                hint: "",
                whammy: None,
                pb_delta: None,
            }),
            default_view(false, 96, 28),
        )
        .unwrap();
        let text = String::from_utf8(out).unwrap();
        assert!(text.contains("⢀⣿│") && text.contains("│⣿⡀"));

        let mut out = Vec::new();
        frame(
            &mut out,
            &mut scratch,
            &notes,
            0.95,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: fm(1),
                hint: "",
                whammy: None,
                pb_delta: None,
            }),
            HighwayView {
                color: false,
                theme: Theme::Stealth,
                rows_per_second: DEFAULT_ROWS_PER_SECOND,
                columns: 96,
                height: 28,
                spectrum: None,
            },
        )
        .unwrap();
        let stealth = String::from_utf8(out).unwrap();
        assert!(stealth.contains("htop") && stealth.contains("╭─C0──C1──C2──C3──C4─╮"));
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
                    pb_delta: None,
                }),
                default_view(color, columns, 28),
            )
            .unwrap();
            String::from_utf8(out).unwrap()
        };
        let mut g = Game::default();
        let empty = render(&g, 1., 96, false);
        assert!(empty.contains("▄★▄ ▄★▄"));
        let tile = format!("{}▄★▄\x1b[0m ", Theme::Default.star_head_ink());
        assert!(render(&g, 1., 96, true).contains(&tile.repeat(2)));
        assert!(
            empty
                .lines()
                .skip_while(|l| !l.contains("◀=="))
                .nth(1)
                .unwrap()
                .contains("STAR POWER [····│····║····│····]   0% Charging")
        );
        g.input(&notes, 1., fm(3), true);
        let hopo = render(&g, 2., 96, true);
        assert!(hopo.contains("\x1b[1;94m⢠◇⡄\x1b[0m "));
        assert!(!hopo.contains(Theme::Default.star_head_ink()));
        assert!(render(&g, 2., 96, false).contains("⢠◇⡄ "));
        g.input(&notes, 2., fm(4), true);
        assert!(render(&g, 2., 40, false).contains("STAR POWER [█│✦║·│·]  50% READY"));
        assert!(render(&g, 2.3, 96, false).contains("[████│██✦█║"));
        assert!(render(&g, 2.5, 40, false).contains("STAR POWER [█│█║·│·]  50% READY"));
        assert!(!render(&g, 2., 96, true).contains(Theme::Default.power_road()));
        g.activate(2.);
        let active = render(&g, 2., 96, true);
        assert!(active.contains(Theme::Default.power_road()) && active.contains("50% ACTIVE ×2"));
        let mono = render(&g, 2., 96, false);
        assert!(mono.contains("50% ACTIVE ×2") && !mono.contains(Theme::Default.power_road()));
        g.advance(&notes, 10.);
        assert!(!render(&g, 10., 96, true).contains(Theme::Default.power_road()));
        let accuracy = Game::new(Mode::Accuracy, Default::default());
        let plain = render(&accuracy, 1., 96, true);
        assert!(
            !plain.contains('★')
                && !plain.contains("STAR POWER")
                && !plain.contains(Theme::Default.star_head_ink())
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
                pb_delta: None,
            }),
            default_view(true, 96, 28),
        )
        .unwrap();
        let screen = String::from_utf8(buf).unwrap();
        assert_eq!(screen.matches(Theme::Default.star_head_ink()).count(), 1);
        assert!(screen.contains("\x1b[1;92m▀▀▀ "));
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
                score_panel_row(
                    &mut out,
                    &mut scratch.panel_line,
                    &g,
                    None,
                    0.0,
                    row,
                    25,
                    false,
                    false,
                )
                .unwrap();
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
        // Even standard 80x24 terminals get the clean side panel now.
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
                pb_delta: None,
            }),
            default_view(true, 80, 24),
        )
        .unwrap();
        let text = String::from_utf8(buf).unwrap();
        assert_eq!(text.lines().count(), 24);
        assert!(
            text.lines()
                .any(|l| l.contains("│ │") && l.contains("\x1b[1;93m│  ×3"))
        );
        assert_eq!(text.lines().filter(|l| l.contains("│█│")).count(), 5);
        assert!(!text.contains("ROCK ["));

        // On tall terminals, the 13-row side HUD is vertically centered along the highway.
        let mut tall_buf = Vec::new();
        frame(
            &mut tall_buf,
            &mut scratch,
            &[],
            0.,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: FretMask::EMPTY,
                hint: "",
                whammy: None,
                pb_delta: None,
            }),
            default_view(false, 100, 40),
        )
        .unwrap();
        let tall = String::from_utf8(tall_buf).unwrap();
        let rock_line = tall.lines().position(|l| l.contains("ROCK ")).unwrap();
        assert!(
            (8..=16).contains(&rock_line),
            "expected vertically centered ROCK panel on 40-row screen, got line {rock_line}"
        );

        // Live PB pace delta and right-side AUDIO EQ visualizer render cleanly on 80x24+.
        let mut vis_buf = Vec::new();
        frame(
            &mut vis_buf,
            &mut scratch,
            &[],
            0.,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: FretMask::EMPTY,
                hint: "",
                whammy: None,
                pb_delta: Some(1250),
            }),
            HighwayView {
                color: false,
                theme: Theme::Synthwave,
                rows_per_second: DEFAULT_ROWS_PER_SECOND,
                columns: 96,
                height: 24,
                spectrum: Some([90, 75, 60, 50, 40, 30, 20, 10]),
            },
        )
        .unwrap();
        let vis = String::from_utf8(vis_buf).unwrap();
        assert!(vis.contains("PB +1,250"));
        assert!(vis.contains("╭─ AUDIO EQ ────╮"));
        assert!(vis.contains("╰───────────────╯"));
    }

    #[test]
    fn multiplier_and_rock_meter_effects_keep_alignment_and_exact_height() {
        let notes: Vec<_> = (0..55)
            .map(|i| Note {
                at: 1.0 + i as f64 * 0.25,
                mask: fm(1),
                visible_until: 1.0 + i as f64 * 0.25,
                ..Default::default()
            })
            .collect();
        let mut g = Game::default();
        // Hit 10 notes -> tier up to x2 + smooth eighth-block rock rise (+20% -> 70%).
        for n in &notes[..10] {
            g.input(&notes, n.at, fm(1), true);
        }
        let t10 = notes[9].at + 0.05;
        let mut scratch = BoardBuf::default();
        for row in 1..=7 {
            let mut out = Vec::new();
            score_panel_row(
                &mut out,
                &mut scratch.panel_line,
                &g,
                None,
                t10,
                row,
                25,
                false,
                false,
            )
            .unwrap();
            assert_eq!(scratch.panel_line.chars().count(), 19);
        }
        let mut out = Vec::new();
        frame(
            &mut out,
            &mut scratch,
            &notes,
            t10,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: fm(1),
                hint: "",
                whammy: None,
                pb_delta: None,
            }),
            default_view(false, 80, 24),
        )
        .unwrap();
        let tier_up = String::from_utf8(out).unwrap();
        assert!(tier_up.contains("✦×2✦") && tier_up.contains("70%▲") && tier_up.contains("★ FC"));

        // Hit through 50 notes -> milestone banner & hype 100% rock meter!
        for n in &notes[10..50] {
            g.input(&notes, n.at, fm(1), true);
        }
        let t50 = notes[49].at + 0.05;
        for row in 1..=7 {
            let mut out = Vec::new();
            score_panel_row(
                &mut out,
                &mut scratch.panel_line,
                &g,
                None,
                t50,
                row,
                25,
                false,
                false,
            )
            .unwrap();
            assert_eq!(
                scratch.panel_line.chars().count(),
                19,
                "milestone row {row}: {:?}",
                scratch.panel_line
            );
        }
        let mut out = Vec::new();
        frame(
            &mut out,
            &mut scratch,
            &notes,
            t50,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: fm(1),
                hint: "",
                whammy: None,
                pb_delta: None,
            }),
            default_view(false, 80, 24),
        )
        .unwrap();
        let milestone = String::from_utf8(out).unwrap();
        assert!(
            milestone.contains("★ 50 STREAK")
                && milestone.contains("✦MAX✦")
                && milestone.contains("ROCK")
        );

        // Miss -> combo break recoil + rock drop arrow.
        let t_miss = notes[50].at + 0.12;
        g.advance(&notes, t_miss);
        let mut out = Vec::new();
        frame(
            &mut out,
            &mut scratch,
            &notes,
            t_miss + 0.02,
            "Expert",
            Some(PlayerHud {
                game: &g,
                held: FretMask::EMPTY,
                hint: "",
                whammy: None,
                pb_delta: None,
            }),
            default_view(false, 80, 24),
        )
        .unwrap();
        let broken = String::from_utf8(out).unwrap();
        assert!(broken.contains("✗×1") && broken.contains("BREAK") && broken.contains("95%▼"));

        // Verify exact line count across layout combinations (no terminal scrolling).
        for (cols, height, mode, practice, whammy) in [
            (80, 24, Mode::Standard, false, None),
            (80, 24, Mode::Standard, false, Some(40)),
            (80, 24, Mode::Accuracy, false, None),
            (60, 24, Mode::Standard, false, None),
            (80, 24, Mode::Standard, true, None),
            (60, 24, Mode::Standard, true, Some(20)),
        ] {
            let mut gm = Game::new(mode, Default::default());
            gm.practice = practice;
            let mut buf = Vec::new();
            frame(
                &mut buf,
                &mut scratch,
                &[],
                0.0,
                "Expert",
                Some(PlayerHud {
                    game: &gm,
                    held: FretMask::EMPTY,
                    hint: "A–G frets",
                    whammy,
                    pb_delta: None,
                }),
                default_view(false, cols, height),
            )
            .unwrap();
            assert_eq!(
                String::from_utf8(buf).unwrap().lines().count(),
                height,
                "height mismatch for cols={cols} mode={mode:?} practice={practice} whammy={whammy:?}"
            );
        }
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
                    pb_delta: None,
                }),
                default_view(true, 0, 0),
            )
            .unwrap();
            String::from_utf8(out).unwrap()
        };
        let mut g = Game::default();
        assert!(render(&g, 1.).contains("\x1b[1;95m▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄▄\x1b[0m"));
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
                default_view(false, 96, height),
            )
            .unwrap();
            let text = String::from_utf8(buf).unwrap();
            assert_eq!(text.lines().count(), height);
            assert_eq!(
                text.lines().position(|s| s.contains("◀==")),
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
        timing_bar(&mut buf, &game, 1.02, 0, false, false).unwrap();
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
            default_view(false, 0, 0),
        )
        .unwrap();
        assert!(
            String::from_utf8(buf)
                .unwrap()
                .contains("==▶ ▄▄▄ ▄▄▄ [_] [_] [_] ◀==")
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
            default_view(false, 0, 0),
        )
        .unwrap();
        let text = String::from_utf8(buf).unwrap();
        let highway: Vec<_> = text
            .lines()
            .filter(|l| l.starts_with("    │") || l.contains("◀=="))
            .collect();
        assert!(highway[DEFAULT_ROWS - 3].contains("│    ⢠⣤⡄"));
        assert!(highway[DEFAULT_ROWS - 2].contains("│▄▄▄     "));
        assert!(highway[DEFAULT_ROWS - 1].contains("==▶ ▄▄▄ ▄▄▄"));
    }

    #[test]
    fn judgments_render_beneath_the_target_then_clear() {
        let notes = [1., 2., 3.].map(|at| Note {
            at,
            mask: fm(5),
            visible_until: at,
            ..Default::default()
        });
        let mut game = Game::default();
        let gauge = |game: &Game, now| {
            let mut buf = Vec::new();
            timing_bar(&mut buf, game, now, 0, false, false).unwrap();
            String::from_utf8(buf).unwrap()
        };
        game.input(&notes, 0.95, fm(5), true);
        assert!(gauge(&game, 1.).contains("▕···●··│······▏  -50ms EARLY"));
        // After pulse fades, idle gauge returns cleanly to center tick without stale text.
        assert!(gauge(&game, 1.5).contains("▕······│······▏"));
        assert!(!gauge(&game, 1.5).contains("EARLY"));
        // ON TIME hit with slight offset shows exact signed ms.
        game.input(&notes, 2.008, fm(5), true);
        assert!(gauge(&game, 2.02).contains("ON TIME +8ms"));
        game.advance(&notes, 3.11);
        assert!(gauge(&game, 3.12).contains("▕······✗······▏  MISS"));
    }
}

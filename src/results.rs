use crate::{
    DIFFICULTIES, Instrument,
    chart::SongSection,
    game::{Mode, StrumStats},
    input::Inputs,
    instrument::{FretMask, Selection},
    theme::Theme,
};
use crossterm::event::KeyCode;
use serde::{Deserialize, Serialize};
use std::{
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub const GHOST_BUCKETS: usize = 20;

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct PbGhost {
    pub duration: f64,
    pub scores: Vec<u64>,
}

impl PbGhost {
    pub fn score_at(&self, now: f64) -> Option<u64> {
        if self.duration <= 0.0 || self.scores.is_empty() || now < 0.0 {
            return None;
        }
        let n = self.scores.len();
        let frac = (now / self.duration).clamp(0.0, 1.0);
        let pos = frac * n as f64;
        let idx = (pos.floor() as usize).min(n);
        if idx == 0 {
            return Some((self.scores[0] as f64 * pos).round() as u64);
        }
        if idx >= n {
            return Some(self.scores[n - 1]);
        }
        let prev = self.scores[idx - 1] as f64;
        let next = self.scores[idx] as f64;
        let t = pos - idx as f64;
        Some((prev + (next - prev) * t).round() as u64)
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct WeakestSection {
    pub section: SongSection,
    pub hits: usize,
    pub misses: usize,
}

impl WeakestSection {
    pub fn hit_percent(&self) -> f64 {
        100.0 * self.hits as f64 / (self.hits + self.misses).max(1) as f64
    }
}

pub fn weakest_section(
    sections: &[SongSection],
    note_results: &[(f64, bool)],
) -> Option<WeakestSection> {
    if sections.is_empty() || note_results.is_empty() {
        return None;
    }
    let mut best: Option<WeakestSection> = None;
    for sec in sections {
        let mut hits = 0usize;
        let mut misses = 0usize;
        for &(at, hit) in note_results {
            if at >= sec.start - 0.001 && at < sec.end + 0.001 {
                if hit {
                    hits += 1;
                } else {
                    misses += 1;
                }
            }
        }
        if misses == 0 {
            continue;
        }
        let cand = WeakestSection {
            section: sec.clone(),
            hits,
            misses,
        };
        let replace = match &best {
            None => true,
            Some(cur) => {
                let c_pct = cand.hit_percent();
                let b_pct = cur.hit_percent();
                c_pct < b_pct - 0.05 || ((c_pct - b_pct).abs() <= 0.05 && cand.misses > cur.misses)
            }
        };
        if replace {
            best = Some(cand);
        }
    }
    best
}

/// Build a 17-bin timing sparkline (`-100ms` .. `0ms` .. `+100ms`) plus mean & std-dev in ms.
pub fn timing_histogram(offsets_ms: &[i16]) -> Option<(String, f64, f64)> {
    if offsets_ms.is_empty() {
        return None;
    }
    const BINS: usize = 17;
    let mut counts = [0u32; BINS];
    let mut sum = 0.0f64;
    for &ms in offsets_ms {
        let clamped = f64::from(ms.clamp(-100, 100));
        sum += clamped;
        let norm = (clamped + 100.0) / 200.0;
        let bin = ((norm * (BINS - 1) as f64).round() as usize).min(BINS - 1);
        counts[bin] += 1;
    }
    let mean = sum / offsets_ms.len() as f64;
    let var = offsets_ms
        .iter()
        .map(|&ms| {
            let d = f64::from(ms.clamp(-100, 100)) - mean;
            d * d
        })
        .sum::<f64>()
        / offsets_ms.len() as f64;
    let stddev = var.sqrt();
    let peak = counts.iter().copied().max().unwrap_or(1).max(1);
    let glyphs = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let mut spark = String::with_capacity(BINS * 3);
    for (idx, &c) in counts.iter().enumerate() {
        if c == 0 {
            spark.push(if idx == BINS / 2 { '│' } else { '·' });
        } else {
            let level = (((c as usize) * 7) / peak as usize).min(7);
            spark.push(glyphs[level]);
        }
    }
    Some((spark, mean, stddev))
}

#[derive(Clone, Debug, PartialEq)]
pub enum ResultsAction {
    Retry,
    Exit,
    PracticeWeakest(SongSection),
}

pub struct ResultCard {
    pub mode: Mode,
    pub points: u64,
    pub best: usize,
    pub hits: usize,
    pub perfect_hits: usize,
    pub early_hits: usize,
    pub late_hits: usize,
    pub misses: usize,
    pub completed: usize,
    pub dropped: usize,
    pub strums: StrumStats,
    pub timing: f64,
    pub eligible: bool,
    pub failed: bool,
    pub hit_offsets_ms: Vec<i16>,
    pub weakest_section: Option<WeakestSection>,
    pub ghost: Option<PbGhost>,
}

impl ResultCard {
    pub fn total_notes(&self) -> usize {
        self.hits + self.misses
    }

    pub fn hit_percent(&self) -> f64 {
        100.0 * self.hits as f64 / self.total_notes().max(1) as f64
    }

    pub fn is_fc(&self) -> bool {
        !self.failed
            && self.hits > 0
            && self.misses == 0
            && self.best == self.hits
            && self.strums.extra == 0
            && self.strums.wrong == 0
    }

    pub fn rating(&self) -> (u8, &'static str) {
        if self.failed {
            return (0, "FAILED");
        }
        if self.is_fc() {
            return (5, "S+");
        }
        let pct = self.hit_percent();
        if pct >= 98.0 {
            (5, "S")
        } else if pct >= 95.0 {
            (5, "A")
        } else if pct >= 90.0 {
            (4, "A")
        } else if pct >= 80.0 {
            (3, "B")
        } else if pct >= 70.0 {
            (2, "C")
        } else if pct >= 50.0 {
            (1, "D")
        } else {
            (0, "D")
        }
    }
}

pub fn format_commas(mut n: u64) -> String {
    if n == 0 {
        return "0".into();
    }
    let mut rev = Vec::new();
    let mut digits = 0;
    while n > 0 {
        if digits > 0 && digits % 3 == 0 {
            rev.push(b',');
        }
        rev.push(b'0' + (n % 10) as u8);
        n /= 10;
        digits += 1;
    }
    rev.reverse();
    String::from_utf8(rev).unwrap_or_default()
}

pub fn eighth_bar(percent: f64, width: usize) -> String {
    let clamped = percent.clamp(0.0, 100.0);
    let sub = ((clamped / 100.0) * (width * 8) as f64).round() as usize;
    let glyphs = ['·', '▏', '▎', '▍', '▌', '▋', '▊', '▉', '█'];
    let mut out = String::with_capacity(width * 3);
    for cell in 0..width {
        let level = sub.saturating_sub(cell * 8).min(8);
        out.push(glyphs[level]);
    }
    out
}

fn truncate_chars(s: &str, max_chars: usize) -> String {
    let count = s.chars().count();
    if count <= max_chars {
        return s.to_owned();
    }
    if max_chars <= 1 {
        return "…".into();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

enum RecordOutcome {
    Failed,
    Unranked,
    FirstBest,
    NewBest { prev: u64, delta: u64 },
    Tied { prev: u64 },
    BelowBest { prev: u64, gap: u64 },
    SaveError(String),
}

// Identify chart contents rather than a machine-specific library path. Version
// the rules so future multiplier/star-power changes don't compete with these PBs.
pub fn key_from_hash(hash: u64, choice: Selection, mode: Mode) -> String {
    let version = if mode == Mode::Standard { "v3" } else { "v1" };
    // Lead is the original record format; leave those filenames untouched.
    let prefix = match choice.part {
        Instrument::Lead => "",
        Instrument::Bass => "bass-",
        Instrument::Rhythm => "rhythm-",
        Instrument::Coop => "coop-",
    };
    let difficulty = DIFFICULTIES[choice.level];
    format!("{version}-{hash:016x}-{prefix}{difficulty}-{}", mode.name())
}

#[cfg(test)]
pub fn key(dir: &Path, choice: Selection, mode: Mode) -> io::Result<String> {
    let files = crate::chart::SongFiles::from_dir(dir)?;
    let path = files
        .chart_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing chart"))?;
    let bytes = fs::read(path)?;
    Ok(key_from_hash(
        crate::chart::content_hash(&bytes),
        choice,
        mode,
    ))
}

fn record_dir() -> Option<PathBuf> {
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))?;
    let slug = crate::settings::active_profile_slug();
    Some(match slug {
        Some(s) => base.join("fretline/profiles").join(s).join("records"),
        None => base.join("fretline/records"),
    })
}

pub fn read_best(hash: u64, choice: Selection, mode: Mode) -> Option<u64> {
    let root = record_dir()?;
    let key = key_from_hash(hash, choice, mode);
    fs::read_to_string(root.join(key))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
}

pub fn read_ghost(key: &str) -> Option<PbGhost> {
    let root = record_dir()?;
    let raw = fs::read_to_string(root.join(format!("{key}.ghost.json"))).ok()?;
    serde_json::from_str(&raw).ok()
}

fn save_ghost(root: &Path, key: &str, ghost: &PbGhost) {
    if let Ok(json) = serde_json::to_string(ghost) {
        let _ = crate::atomic_write(&root.join(format!("{key}.ghost.json")), json.as_bytes());
    }
}

fn update(root: &Path, key: &str, points: u64) -> io::Result<Option<u64>> {
    fs::create_dir_all(root)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".lock"))?;
    lock.lock()?;
    let path = root.join(key);
    let previous = match fs::read_to_string(&path) {
        Ok(s) => Some(s.trim().parse::<u64>().map_err(io::Error::other)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if previous.is_none_or(|p| points > p) {
        crate::atomic_write(&path, points.to_string().as_bytes())?;
    }
    Ok(previous)
}

fn box_row(
    out: &mut String,
    pad: usize,
    border_ink: &str,
    text_ink: &str,
    reset: &str,
    inner_width: usize,
    content: &str,
) {
    let clipped = truncate_chars(content, inner_width);
    let visible = clipped.chars().count();
    let trail = inner_width.saturating_sub(visible);
    let _ = writeln!(
        out,
        "{:pad$}{border_ink}│{reset}{text_ink}{clipped}{:trail$}{reset}{border_ink}│{reset}\x1b[K",
        "", ""
    );
}

#[allow(clippy::too_many_arguments)]
fn render_card(
    card: &ResultCard,
    outcome: &RecordOutcome,
    song_title: &str,
    heading: &str,
    library: bool,
    theme: Theme,
    size: (u16, u16),
    color: bool,
) -> String {
    let cols = usize::from(size.0).max(54);
    let rows = usize::from(size.1);
    let inner = 52usize;
    let total_w = inner + 2;
    let pad = cols.saturating_sub(total_w) / 2;
    let stealth = theme.is_stealth();

    let (border_ink, accent_ink, reset, dim_ink) = if !color {
        ("", "", "", "")
    } else if card.failed {
        ("\x1b[1;91m", "\x1b[1;91m", "\x1b[0m", "\x1b[2m")
    } else if stealth {
        ("\x1b[90m", "\x1b[1;32m", "\x1b[0m", "\x1b[2m")
    } else {
        (
            theme.power_rail(),
            theme.particle_ink(),
            "\x1b[0m",
            "\x1b[2m",
        )
    };

    let (stars, grade) = card.rating();
    let grade_ink = if !color {
        ""
    } else if card.failed || grade == "D" {
        "\x1b[1;91m"
    } else if card.is_fc() || grade == "S+" || grade == "S" {
        "\x1b[1;93m"
    } else if grade == "A" || grade == "B" {
        "\x1b[1;92m"
    } else {
        "\x1b[93m"
    };

    let bar_ink = |pct: f64| -> &'static str {
        if !color {
            ""
        } else if pct >= 90.0 {
            "\x1b[1;92m"
        } else if pct >= 70.0 {
            "\x1b[93m"
        } else {
            "\x1b[1;91m"
        }
    };

    let mut out = String::with_capacity(2048);
    out.push_str("\x1b[H");
    let extra_rows =
        usize::from(!card.hit_offsets_ms.is_empty()) + usize::from(card.weakest_section.is_some());
    let card_height = 17usize + extra_rows;
    let top_pad = rows.saturating_sub(card_height) / 2;
    for _ in 0..top_pad {
        out.push_str("\x1b[K\n");
    }

    // Top border with heading
    let tag = if stealth {
        if card.failed { "EXIT 1" } else { "BUILD OK" }
    } else if card.failed {
        "SONG FAILED"
    } else {
        "RESULTS"
    };
    let header_label = truncate_chars(&format!("{tag} · {heading}"), inner - 4);
    let dash_count = inner.saturating_sub(header_label.chars().count() + 3);
    let _ = write!(out, "{:pad$}{border_ink}╭─ {header_label} ", "");
    for _ in 0..dash_count {
        out.push('─');
    }
    let _ = writeln!(out, "╮{reset}\x1b[K");

    // Song title + mode subtitle
    let title_line = format!("  {}", truncate_chars(song_title, inner - 4));
    box_row(
        &mut out,
        pad,
        border_ink,
        if color { "\x1b[1;97m" } else { "" },
        reset,
        inner,
        &title_line,
    );
    let mode_line = format!("  {} Mode", card.mode.name());
    box_row(&mut out, pad, border_ink, dim_ink, reset, inner, &mode_line);

    // Divider
    let _ = write!(out, "{:pad$}{border_ink}├", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "┤{reset}\x1b[K");

    // Stars + FC/Status badge + Grade
    let mut star_row = String::new();
    for i in 0..5 {
        if i > 0 {
            star_row.push(' ');
        }
        star_row.push(if i < stars { '★' } else { '☆' });
    }
    let mid_badge = if card.failed {
        "  ROCK DEPLETED  "
    } else if card.is_fc() {
        "  ✦ FULL COMBO ✦ "
    } else if !card.eligible {
        "    UNRANKED     "
    } else {
        "                 "
    };
    let rating_line = format!("   {star_row}   {mid_badge}   GRADE {grade:<6}");
    box_row(
        &mut out,
        pad,
        border_ink,
        grade_ink,
        reset,
        inner,
        &rating_line,
    );

    // Score + Personal Best line
    let score_line = format!("  SCORE          {} pts", format_commas(card.points));
    box_row(
        &mut out,
        pad,
        border_ink,
        accent_ink,
        reset,
        inner,
        &score_line,
    );
    let (pb_ink, pb_text) = match outcome {
        RecordOutcome::Failed => (
            if color { "\x1b[91m" } else { "" },
            "  No record saved · Rock meter depleted".into(),
        ),
        RecordOutcome::Unranked => (dim_ink, "  Practice used · Unranked run".into()),
        RecordOutcome::FirstBest => (
            if color { "\x1b[1;96m" } else { "" },
            "  ★ FIRST PERSONAL BEST!".into(),
        ),
        RecordOutcome::NewBest { prev, delta } => (
            if color { "\x1b[1;93m" } else { "" },
            format!(
                "  ★ NEW PERSONAL BEST! (+{} vs {})",
                format_commas(*delta),
                format_commas(*prev)
            ),
        ),
        RecordOutcome::Tied { prev } => (
            if color { "\x1b[1;96m" } else { "" },
            format!("  Personal best tied ({} pts)", format_commas(*prev)),
        ),
        RecordOutcome::BelowBest { prev, gap } => (
            dim_ink,
            format!(
                "  Best: {} pts  (-{})",
                format_commas(*prev),
                format_commas(*gap)
            ),
        ),
        RecordOutcome::SaveError(e) => (dim_ink, format!("  Record not saved: {e}")),
    };
    box_row(&mut out, pad, border_ink, pb_ink, reset, inner, &pb_text);

    // Divider
    let _ = write!(out, "{:pad$}{border_ink}├", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "┤{reset}\x1b[K");

    // Visual accuracy & timing eighth-block bars
    let hit_pct = card.hit_percent();
    let notes_line = format!(
        "  Notes Hit   [{}] {:5.1}% ({}/{})",
        eighth_bar(hit_pct, 14),
        hit_pct,
        card.hits,
        card.total_notes()
    );
    box_row(
        &mut out,
        pad,
        border_ink,
        bar_ink(hit_pct),
        reset,
        inner,
        &notes_line,
    );

    let timing_line = format!(
        "  Timing Acc  [{}] {:5.1}%",
        eighth_bar(card.timing, 14),
        card.timing
    );
    box_row(
        &mut out,
        pad,
        border_ink,
        bar_ink(card.timing),
        reset,
        inner,
        &timing_line,
    );

    let combo_line = format!("  Best Combo  {}", format_commas(card.best as u64));
    box_row(
        &mut out,
        pad,
        border_ink,
        if color { "\x1b[1;97m" } else { "" },
        reset,
        inner,
        &combo_line,
    );

    // Divider
    let _ = write!(out, "{:pad$}{border_ink}├", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "┤{reset}\x1b[K");

    // Hit timing + sustain + strum breakdown
    let timing_detail = format!(
        "  Hits        {} perfect · {} early · {} late",
        card.perfect_hits, card.early_hits, card.late_hits
    );
    box_row(
        &mut out,
        pad,
        border_ink,
        dim_ink,
        reset,
        inner,
        &timing_detail,
    );

    let hold_detail = format!(
        "  Sustains    {} held · {} dropped",
        card.completed, card.dropped
    );
    box_row(
        &mut out,
        pad,
        border_ink,
        dim_ink,
        reset,
        inner,
        &hold_detail,
    );

    let strum_detail = format!(
        "  Strums      {} wrong frets · {} extra",
        card.strums.wrong, card.strums.extra
    );
    box_row(
        &mut out,
        pad,
        border_ink,
        dim_ink,
        reset,
        inner,
        &strum_detail,
    );

    if let Some((spark, mean, stddev)) = timing_histogram(&card.hit_offsets_ms) {
        let mean_i = mean.round() as i32;
        let sd_i = stddev.round() as i32;
        let hist_line = format!("  Offset [{spark}] {mean_i:+}ms ±{sd_i}ms");
        let hist_ink = if !color {
            ""
        } else if mean_i.abs() <= 10 {
            "\x1b[1;92m"
        } else if mean_i.abs() <= 25 {
            "\x1b[93m"
        } else {
            "\x1b[91m"
        };
        box_row(
            &mut out, pad, border_ink, hist_ink, reset, inner, &hist_line,
        );
    }

    if let Some(weak) = &card.weakest_section {
        let weak_line = format!(
            "  Weakest     {} ({:.0}% · {} miss)",
            truncate_chars(&weak.section.name, 20),
            weak.hit_percent(),
            weak.misses
        );
        box_row(
            &mut out,
            pad,
            border_ink,
            if color { "\x1b[93m" } else { "" },
            reset,
            inner,
            &weak_line,
        );
    }

    // Bottom border
    let _ = write!(out, "{:pad$}{border_ink}╰", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "╯{reset}\x1b[K");

    // Action footer
    let exit_label = if library { "Library" } else { "Finish" };
    let green = if color { "\x1b[1;92m" } else { "" };
    let yellow = if color { "\x1b[1;93m" } else { "" };
    let red = if color { "\x1b[1;91m" } else { "" };
    if card.weakest_section.is_some() {
        let _ = write!(
            out,
            "{:pad$} {green}[Enter]{reset} Retry  {yellow}[P]{reset} Practice 75%  {red}[Esc]{reset} {exit_label}\x1b[K\x1b[J",
            ""
        );
    } else {
        let _ = write!(
            out,
            "{:pad$}   {green}[Green / Enter]{reset} Retry    {red}[Red / Esc]{reset} {exit_label}\x1b[K\x1b[J",
            ""
        );
    }
    out
}

#[allow(clippy::too_many_arguments)]
pub fn screen(
    inputs: &mut Inputs,
    card: &ResultCard,
    key: &str,
    song_title: &str,
    heading: &str,
    library: bool,
    theme: Theme,
) -> Result<ResultsAction, String> {
    let outcome = if card.failed {
        RecordOutcome::Failed
    } else if !card.eligible {
        RecordOutcome::Unranked
    } else {
        match record_dir()
            .ok_or_else(|| io::Error::other("no user data directory"))
            .and_then(|root| {
                let prev = update(&root, key, card.points)?;
                if prev.is_none_or(|p| card.points > p)
                    && let Some(ghost) = &card.ghost
                {
                    save_ghost(&root, key, ghost);
                }
                Ok(prev)
            }) {
            Ok(None) => RecordOutcome::FirstBest,
            Ok(Some(prev)) if card.points > prev => RecordOutcome::NewBest {
                prev,
                delta: card.points - prev,
            },
            Ok(Some(prev)) if card.points == prev => RecordOutcome::Tied { prev },
            Ok(Some(prev)) => RecordOutcome::BelowBest {
                prev,
                gap: prev - card.points,
            },
            Err(e) => RecordOutcome::SaveError(e.to_string()),
        }
    };
    let color = crate::color_enabled();
    let mut redraw = true;
    loop {
        if redraw {
            let rendered = render_card(
                card,
                &outcome,
                song_title,
                heading,
                library,
                theme,
                inputs.terminal_size(),
                color,
            );
            let mut out = io::stdout().lock();
            out.write_all(rendered.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut choice = None;
        let batch = inputs
            .events(true, |_, before, held, _| {
                let press = held.rising_edges(before);
                if press.contains(FretMask::RED) {
                    choice = Some(ResultsAction::Exit);
                } else if press.contains(FretMask::GREEN) {
                    choice = Some(ResultsAction::Retry);
                } else if press.contains(FretMask::YELLOW)
                    && let Some(weak) = &card.weakest_section
                {
                    choice = Some(ResultsAction::PracticeWeakest(weak.section.clone()));
                }
            })
            .map_err(|e| e.to_string())?;
        if inputs.quit || batch.keys.contains(&KeyCode::Esc) {
            return Ok(ResultsAction::Exit);
        }
        if batch.keys.contains(&KeyCode::Enter) {
            return Ok(ResultsAction::Retry);
        }
        if batch
            .keys
            .iter()
            .any(|k| matches!(k, KeyCode::Char('p' | 'P')))
            && let Some(weak) = &card.weakest_section
        {
            return Ok(ResultsAction::PracticeWeakest(weak.section.clone()));
        }
        if let Some(action) = choice {
            return Ok(action);
        }
        if batch.resized {
            redraw = true;
        } else {
            inputs.wait(None);
        }
    }
}

pub struct SetlistEntryResult {
    pub title: String,
    pub points: u64,
    pub stars: u8,
    pub grade: &'static str,
    pub hit_percent: f64,
    pub is_fc: bool,
}

pub fn render_setlist_card(
    entries: &[SetlistEntryResult],
    theme: Theme,
    size: (u16, u16),
    color: bool,
) -> String {
    let cols = usize::from(size.0).max(58);
    let rows = usize::from(size.1);
    let inner = 56usize;
    let total_w = inner + 2;
    let pad = cols.saturating_sub(total_w) / 2;
    let stealth = theme.is_stealth();
    let (border_ink, accent_ink, reset, dim_ink) = if !color {
        ("", "", "", "")
    } else if stealth {
        ("\x1b[90m", "\x1b[1;32m", "\x1b[0m", "\x1b[2m")
    } else {
        (
            theme.power_rail(),
            theme.particle_ink(),
            "\x1b[0m",
            "\x1b[2m",
        )
    };

    let total_score: u64 = entries.iter().map(|e| e.points).sum();
    let total_stars: u32 = entries.iter().map(|e| u32::from(e.stars)).sum();
    let max_stars = entries.len() as u32 * 5;
    let avg_acc = if entries.is_empty() {
        0.0
    } else {
        entries.iter().map(|e| e.hit_percent).sum::<f64>() / entries.len() as f64
    };
    let fcs = entries.iter().filter(|e| e.is_fc).count();

    let shown = entries.len().min(8);
    let card_height = 10 + shown;
    let top_pad = rows.saturating_sub(card_height) / 2;

    let mut out = String::with_capacity(2048);
    out.push_str("\x1b[H");
    for _ in 0..top_pad {
        out.push_str("\x1b[K\n");
    }

    let header = format!("SETLIST COMPLETE · {} songs", entries.len());
    let dash_count = inner.saturating_sub(header.chars().count() + 3);
    let _ = write!(out, "{:pad$}{border_ink}╭─ {header} ", "");
    for _ in 0..dash_count {
        out.push('─');
    }
    let _ = writeln!(out, "╮{reset}\x1b[K");

    let score_line = format!("  TOTAL SCORE    {} pts", format_commas(total_score));
    box_row(
        &mut out,
        pad,
        border_ink,
        accent_ink,
        reset,
        inner,
        &score_line,
    );
    let stats_line = format!(
        "  STARS {total_stars}/{max_stars} ★   AVG ACC {avg_acc:5.1}%   FC {fcs}/{}",
        entries.len()
    );
    box_row(
        &mut out,
        pad,
        border_ink,
        if color { "\x1b[1;93m" } else { "" },
        reset,
        inner,
        &stats_line,
    );

    let _ = write!(out, "{:pad$}{border_ink}├", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "┤{reset}\x1b[K");

    for (idx, e) in entries.iter().take(shown).enumerate() {
        let fc_tag = if e.is_fc { "★" } else { " " };
        let line = format!(
            "  {}. {:<24} {:>8} {:>2} {:>5.1}% {fc_tag}",
            idx + 1,
            truncate_chars(&e.title, 24),
            format_commas(e.points),
            e.grade,
            e.hit_percent
        );
        box_row(
            &mut out,
            pad,
            border_ink,
            if color { "\x1b[1;97m" } else { "" },
            reset,
            inner,
            &line,
        );
    }
    if entries.len() > shown {
        let more = format!("  … and {} more songs", entries.len() - shown);
        box_row(&mut out, pad, border_ink, dim_ink, reset, inner, &more);
    }

    let _ = write!(out, "{:pad$}{border_ink}╰", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "╯{reset}\x1b[K");
    let _ = write!(
        out,
        "{:pad$}   Enter / Green / Esc: Back to library\x1b[K\x1b[J",
        ""
    );
    out
}

pub fn setlist_screen(
    inputs: &mut Inputs,
    entries: &[SetlistEntryResult],
    theme: Theme,
) -> Result<(), String> {
    let color = crate::color_enabled();
    let mut redraw = true;
    loop {
        if redraw {
            let rendered = render_setlist_card(entries, theme, inputs.terminal_size(), color);
            let mut out = io::stdout().lock();
            out.write_all(rendered.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut done = false;
        let batch = inputs
            .events(true, |_, before, held, _| {
                let press = held.rising_edges(before);
                if press.contains(FretMask::RED) || press.contains(FretMask::GREEN) {
                    done = true;
                }
            })
            .map_err(|e| e.to_string())?;
        if done
            || inputs.quit
            || batch.keys.contains(&KeyCode::Esc)
            || batch.keys.contains(&KeyCode::Enter)
        {
            return Ok(());
        }
        if batch.resized {
            redraw = true;
        } else {
            inputs.wait(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn records_are_content_difficulty_and_mode_specific_and_never_decrease() {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let chart = root.join("notes.chart");
        fs::write(&chart, "chart one").unwrap();
        let hard = Selection {
            part: Instrument::Lead,
            level: 2,
        };
        let k = key(root, hard, Mode::Standard).unwrap();
        assert_ne!(
            k,
            key(root, Selection { level: 3, ..hard }, Mode::Standard).unwrap()
        );
        assert_ne!(k, key(root, hard, Mode::Accuracy).unwrap());
        assert_ne!(
            k,
            key(
                root,
                Selection {
                    part: Instrument::Bass,
                    ..hard
                },
                Mode::Standard
            )
            .unwrap()
        );
        fs::write(chart, "chart two").unwrap();
        assert_ne!(k, key(root, hard, Mode::Standard).unwrap());
        assert_eq!(update(root, &k, 50).unwrap(), None);
        assert_eq!(update(root, &k, 40).unwrap(), Some(50));
        assert_eq!(update(root, &k, 80).unwrap(), Some(50));
        assert_eq!(update(root, &k, 80).unwrap(), Some(80));
    }

    #[test]
    fn results_card_formats_fc_new_pb_failed_and_keeps_aligned_box_width() {
        let fc = ResultCard {
            mode: Mode::Standard,
            points: 13975,
            best: 50,
            hits: 50,
            perfect_hits: 46,
            early_hits: 2,
            late_hits: 2,
            misses: 0,
            completed: 4,
            dropped: 0,
            strums: StrumStats::default(),
            timing: 96.4,
            eligible: true,
            failed: false,
            hit_offsets_ms: vec![-8, 0, 5, 2],
            weakest_section: None,
            ghost: None,
        };
        assert!(fc.is_fc());
        assert_eq!(fc.rating(), (5, "S+"));
        let rendered = render_card(
            &fc,
            &RecordOutcome::NewBest {
                prev: 12555,
                delta: 1420,
            },
            "Through the Fire and Flames",
            "Lead Guitar · Expert",
            true,
            Theme::Default,
            (80, 24),
            false,
        );
        assert!(rendered.contains("✦ FULL COMBO ✦"));
        assert!(rendered.contains("GRADE S+"));
        assert!(rendered.contains("13,975 pts"));
        assert!(rendered.contains("NEW PERSONAL BEST! (+1,420 vs 12,555)"));
        assert!(rendered.contains("46 perfect · 2 early · 2 late"));
        for line in rendered.lines() {
            let trimmed = line.trim_end_matches("\x1b[K").trim_start();
            if trimmed.starts_with('╭')
                || trimmed.starts_with('├')
                || trimmed.starts_with('│')
                || trimmed.starts_with('╰')
            {
                assert_eq!(
                    trimmed.chars().count(),
                    54,
                    "misaligned results row: {trimmed:?}"
                );
            }
        }

        let failed = ResultCard {
            failed: true,
            misses: 12,
            ..fc
        };
        assert!(!failed.is_fc());
        assert_eq!(failed.rating(), (0, "FAILED"));
        let fail_screen = render_card(
            &failed,
            &RecordOutcome::Failed,
            "Test Song",
            "Lead Guitar · Expert",
            false,
            Theme::Synthwave,
            (80, 24),
            false,
        );
        assert!(fail_screen.contains("SONG FAILED") && fail_screen.contains("ROCK DEPLETED"));
    }

    #[test]
    fn ghost_pace_histogram_and_weakest_section_compute_accurately() {
        let ghost = PbGhost {
            duration: 100.0,
            scores: vec![1000, 2000, 3000, 4000],
        };
        assert_eq!(ghost.score_at(0.0), Some(0));
        assert_eq!(ghost.score_at(25.0), Some(1000));
        assert_eq!(ghost.score_at(50.0), Some(2000));
        assert_eq!(ghost.score_at(62.5), Some(2500));
        assert_eq!(ghost.score_at(100.0), Some(4000));

        let (spark, mean, sd) = timing_histogram(&[-20, 0, 0, 20]).unwrap();
        assert_eq!(spark.chars().count(), 17);
        assert!(mean.abs() < 0.01);
        assert!(sd > 10.0);

        let sections = vec![
            SongSection {
                name: "Intro".into(),
                start: 0.0,
                end: 10.0,
            },
            SongSection {
                name: "Solo".into(),
                start: 10.0,
                end: 20.0,
            },
        ];
        let results = vec![
            (2.0, true),
            (4.0, true),
            (12.0, true),
            (14.0, false),
            (16.0, false),
        ];
        let weak = weakest_section(&sections, &results).unwrap();
        assert_eq!(weak.section.name, "Solo");
        assert_eq!(weak.hits, 1);
        assert_eq!(weak.misses, 2);
    }
}

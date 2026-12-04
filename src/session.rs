//! Solo playback, practice drill, pause menu, replay recording, and resume countdown.
use std::{
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

use crossterm::event::KeyCode;
use serde::Serialize;

use crate::{
    DIFFICULTIES, Instrument, Riff,
    audio::SongAudio,
    chart::{Chart, TempoMap, apply_song_ini, calibrated_timeline},
    game::{Game, Mode, Note},
    input::{Inputs, wait_slice},
    instrument::{FretMask, Selection},
    playback::{DirectScreen, PlaybackTick, Stop, playback},
    record::{CastRecorder, TitleBar},
    render::{BoardBuf, HighwayView, PlayerHud, frame, scroll_rate},
    results::ResultCard,
    theme::Theme,
};

#[derive(Default)]
pub struct PlayOptions {
    pub theme: Option<Theme>,
    pub record: Option<PathBuf>,
    pub json: bool,
}

#[derive(Serialize)]
struct RunSummary<'a> {
    title: &'a str,
    instrument: String,
    difficulty: &'static str,
    mode: &'static str,
    score: u64,
    hits: usize,
    misses: usize,
    hit_percent: f64,
    timing_percent: f64,
    best_combo: usize,
    completed_holds: usize,
    dropped_holds: usize,
    failed: bool,
    eligible: bool,
}

pub fn run(
    dir: &Path,
    playable: bool,
    part: Option<Instrument>,
    level: Option<&str>,
    riff: Option<Riff>,
    opts: PlayOptions,
) -> Result<(), String> {
    let mut chart = crate::chart::load_chart(dir)?;
    let _ = apply_song_ini(dir, &mut chart.meta);
    let song_title = match (&chart.meta.artist, &chart.meta.name) {
        (Some(a), Some(n)) => format!("{a} — {n}"),
        (None, Some(n)) => n.clone(),
        _ => dir
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned(),
    };
    let Chart {
        tracks,
        timing,
        hash,
        ..
    } = chart;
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
    let (tempo, mut notes) = calibrated_timeline(timing, &levels[choice.level])?;
    if let Some(r) = riff {
        notes.retain(|n| (r.start..r.end).contains(&n.at));
        if notes.is_empty() {
            return Err("no note heads in that loop on this difficulty".into());
        }
        for n in &mut notes {
            n.clamp_ends(r.end);
        }
    }
    let theme = match opts.theme {
        Some(t) => t,
        None => crate::settings::theme()?,
    };
    let audio = SongAudio::discover(dir)?;
    let mut guitar = playable
        .then(Inputs::connect)
        .transpose()
        .map_err(|e| e.to_string())?;
    let mut recorder = if let Some(path) = &opts.record {
        let (w, h) = guitar
            .as_ref()
            .map(Inputs::terminal_size)
            .filter(|&s| s != (0, 0))
            .unwrap_or_else(|| crossterm::terminal::size().unwrap_or((96, 28)));
        let title = format!("Fretline — {song_title} ({choice})");
        Some(CastRecorder::open(path, w, h, &title).map_err(|e| format!("record: {e}"))?)
    } else {
        None
    };

    let screen = DirectScreen::enter().map_err(|e| e.to_string())?;
    let mut last_card = None;
    if riff.is_none()
        && let Some(input) = &mut guitar
    {
        last_card = full_session(
            hash,
            &audio,
            &tempo,
            &notes,
            choice,
            input,
            false,
            theme,
            &song_title,
            recorder.as_mut(),
        )?;
    } else {
        let mut active_theme = theme;
        for pass in 1..=riff.map_or(1, |r| r.passes) {
            let heading = riff.map_or_else(
                || choice.to_string(),
                |r| format!("{choice}   LOOP {pass}/{}", r.passes),
            );
            let card = play_pass(
                &audio,
                &tempo,
                &notes,
                choice.part,
                &heading,
                guitar.as_mut(),
                riff,
                false,
                crate::settings::mode()?,
                &mut active_theme,
                &song_title,
                recorder.as_mut(),
            )?;
            if card.is_none() {
                break;
            }
            last_card = card;
        }
    }
    drop(screen);
    if let Some(rec) = &mut recorder {
        rec.flush().map_err(|e| e.to_string())?;
    }
    if opts.json
        && let Some(card) = last_card
    {
        let total = (card.hits + card.misses).max(1) as f64;
        let summary = RunSummary {
            title: &song_title,
            instrument: choice.part.to_string(),
            difficulty: DIFFICULTIES[choice.level],
            mode: card.mode.name(),
            score: card.points,
            hits: card.hits,
            misses: card.misses,
            hit_percent: (10000.0 * card.hits as f64 / total).round() / 100.0,
            timing_percent: (card.timing * 100.0).round() / 100.0,
            best_combo: card.best,
            completed_holds: card.completed,
            dropped_holds: card.dropped,
            failed: card.failed,
            eligible: card.eligible,
        };
        let json = serde_json::to_string_pretty(&summary).map_err(|e| e.to_string())?;
        println!("{json}");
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
    stream: Option<&str>,
    preloaded: Option<&Chart>,
    choice: Selection,
    guitar: &mut Inputs,
) -> Result<Option<ResultCard>, String> {
    let owned;
    let chart = match preloaded {
        Some(c) => c,
        None => {
            owned = crate::chart::load_chart(dir)?;
            &owned
        }
    };
    let track = chart
        .tracks
        .get(&choice.part)
        .and_then(|levels| levels.get(choice.level))
        .filter(|t| !t.is_empty())
        .ok_or("Selected track is no longer available")?;
    let (tempo, notes) = calibrated_timeline(chart.timing.clone(), track)?;
    let audio = SongAudio::for_library(dir, stream)?;
    let theme = crate::settings::theme()?;
    let title = chart.meta.name.as_deref().unwrap_or("Fretline").to_owned();
    full_session(
        chart.hash, &audio, &tempo, &notes, choice, guitar, true, theme, &title, None,
    )
}

#[allow(clippy::too_many_arguments)]
fn full_session(
    chart_hash: u64,
    audio: &SongAudio,
    tempo: &TempoMap,
    notes: &[Note],
    choice: Selection,
    guitar: &mut Inputs,
    library: bool,
    mut theme: Theme,
    song_title: &str,
    mut recorder: Option<&mut CastRecorder>,
) -> Result<Option<ResultCard>, String> {
    let mode = crate::settings::mode()?;
    let key = crate::results::key_from_hash(chart_hash, choice, mode);
    let heading = format!("{choice} · {}", mode.name());
    loop {
        let Some(card) = play_pass(
            audio,
            tempo,
            notes,
            choice.part,
            &heading,
            Some(guitar),
            None,
            library,
            mode,
            &mut theme,
            song_title,
            recorder.as_deref_mut(),
        )?
        else {
            return Ok(None);
        };
        if !crate::results::screen(
            guitar,
            &card,
            &key,
            song_title,
            &choice.to_string(),
            library,
            theme,
        )? {
            return Ok(Some(card));
        }
    }
}

struct Segment<'a> {
    notes: &'a [Note],
    part: crate::Instrument,
    heading: &'a str,
    song_title: &'a str,
    start: f64,
    end: Option<f64>,
    theme: Theme,
}

#[allow(clippy::too_many_arguments)]
fn play_pass(
    audio: &SongAudio,
    tempo: &TempoMap,
    notes: &[Note],
    part: crate::Instrument,
    heading: &str,
    mut guitar: Option<&mut Inputs>,
    riff: Option<Riff>,
    library: bool,
    mode: Mode,
    theme: &mut Theme,
    song_title: &str,
    mut recorder: Option<&mut CastRecorder>,
) -> Result<Option<ResultCard>, String> {
    let begin = riff.map_or(0., |r| r.start);
    let end = riff.map(|r| r.end);
    let song_len = end
        .unwrap_or_else(|| notes.last().map_or(0., |n| n.visible_until))
        .max(1.0);
    let fail_enabled = guitar.is_some() && riff.is_none() && crate::settings::fail_enabled()?;
    let mut song_at = begin;
    let mut game = Game::new(mode, tempo.clone());
    game.practice = riff.is_some();
    game.fail_enabled = fail_enabled;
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
                    part,
                    heading: &label,
                    song_title,
                    start: d.at,
                    end: Some(d.end),
                    theme: *theme,
                },
                guitar.as_deref_mut(),
                &mut d.game,
                recorder.as_deref_mut(),
            )?
        } else {
            segment(
                audio,
                Segment {
                    notes,
                    part,
                    heading,
                    song_title,
                    start: song_at,
                    end,
                    theme: *theme,
                },
                guitar.as_deref_mut(),
                &mut game,
                recorder.as_deref_mut(),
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
                        if let Some(input) = guitar.as_deref_mut() {
                            if !countdown_solo(input, *theme)? {
                                return Ok(None);
                            }
                            input.clear_keys();
                            game.sync_frets(song_at, input.held());
                        }
                    }
                    if let Some(g) = &mut guitar {
                        g.clear_keys();
                    }
                } else {
                    return Ok(Some(ResultCard {
                        mode: game.mode,
                        hits: game.hits,
                        perfect_hits: game.perfect_hits,
                        early_hits: game.early_hits,
                        late_hits: game.late_hits,
                        misses: game.misses,
                        completed: game.completed,
                        dropped: game.dropped,
                        strums: game.strums,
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
                let active_game = practice.as_ref().map_or(&game, |d| &d.game);
                let choice = pause_menu(
                    input,
                    PauseView {
                        song_title,
                        heading,
                        now,
                        total_len: song_len,
                        game: active_game,
                        drill: practice.is_some(),
                        has_notes: left < right,
                        library,
                    },
                    theme,
                )?;
                match choice {
                    Choice::Resume => {
                        if !countdown_solo(input, *theme)? {
                            return Ok(None);
                        }
                        input.clear_keys();
                        if let Some(d) = &mut practice {
                            d.game.sync_frets(d.at, input.held());
                        } else {
                            game.sync_frets(song_at, input.held());
                        }
                    }
                    Choice::Restart => {
                        practice = None;
                        song_at = begin;
                        game = Game::new(mode, tempo.clone());
                        game.practice = riff.is_some();
                        game.fail_enabled = fail_enabled;
                        practiced = riff.is_some();
                        input.clear_keys();
                    }
                    Choice::Retry => {
                        input.clear_keys();
                        practice.as_mut().unwrap().restart();
                    }
                    Choice::Song => {
                        practice = None;
                        if !countdown_solo(input, *theme)? {
                            return Ok(None);
                        }
                        input.clear_keys();
                        game.sync_frets(song_at, input.held());
                    }
                    Choice::Leave => return Ok(None),
                    Choice::Practice => {
                        practiced = true;
                        input.clear_keys();
                        let mut excerpt = notes[left..right].to_vec();
                        for n in &mut excerpt {
                            n.clamp_ends(song_at);
                        }
                        let mut d = Drill {
                            notes: excerpt,
                            begin: start,
                            end: song_at,
                            at: start,
                            pass: 1,
                            game: Game::new(game.mode, tempo.clone()),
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
        let mode = self.game.mode;
        let tempo = self.game.tempo.clone();
        self.game = Game::new(mode, tempo);
        self.game.practice = true;
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Resume,
    Restart,
    Practice,
    Retry,
    Song,
    Leave,
}

struct PauseView<'a> {
    song_title: &'a str,
    heading: &'a str,
    now: f64,
    total_len: f64,
    game: &'a Game,
    drill: bool,
    has_notes: bool,
    library: bool,
}

fn format_mmss(secs: f64) -> String {
    let total = secs.max(0.0).floor() as u64;
    format!("{}:{:02}", total / 60, total % 60)
}

fn clip_chars(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    if max_chars <= 1 {
        return "…".into();
    }
    let mut out: String = s.chars().take(max_chars - 1).collect();
    out.push('…');
    out
}

fn pause_box_line(
    out: &mut String,
    pad: usize,
    border: &str,
    ink: &str,
    reset: &str,
    inner: usize,
    content: &str,
) {
    let clipped = clip_chars(content, inner);
    let trail = inner.saturating_sub(clipped.chars().count());
    let _ = writeln!(
        out,
        "{:pad$}{border}│{reset}{ink}{clipped}{:trail$}{reset}{border}│{reset}\x1b[K",
        "", ""
    );
}

fn render_countdown_card(n: usize, theme: Theme, size: (u16, u16), color: bool) -> String {
    let cols = usize::from(size.0).max(28);
    let rows = usize::from(size.1);
    let inner = 26usize;
    let pad = cols.saturating_sub(inner + 2) / 2;
    let top_pad = rows.saturating_sub(7) / 2;
    let stealth = theme.is_stealth();
    let (border, accent, dim, reset) = if !color {
        ("", "", "", "")
    } else if stealth {
        ("\x1b[90m", "\x1b[1;32m", "\x1b[2m", "\x1b[0m")
    } else {
        (
            theme.power_rail(),
            theme.particle_ink(),
            "\x1b[2m",
            "\x1b[0m",
        )
    };
    let mut out = String::with_capacity(512);
    out.push_str("\x1b[H");
    for _ in 0..top_pad {
        out.push_str("\x1b[K\n");
    }
    let title = if stealth { "SYNC" } else { "GET READY" };
    let dashes = inner.saturating_sub(title.chars().count() + 3);
    let _ = write!(out, "{:pad$}{border}╭─ {title} ", "");
    for _ in 0..dashes {
        out.push('─');
    }
    let _ = writeln!(out, "╮{reset}\x1b[K");
    pause_box_line(&mut out, pad, border, "", reset, inner, "");
    let label = format!("      Resuming in {n}");
    pause_box_line(
        &mut out,
        pad,
        border,
        if color { "\x1b[1;97m" } else { "" },
        reset,
        inner,
        &label,
    );
    let dots = match n {
        3 => "          ● ● ●",
        2 => "          ● ● ·",
        _ => "          ● · ·",
    };
    pause_box_line(&mut out, pad, border, accent, reset, inner, dots);
    pause_box_line(&mut out, pad, border, "", reset, inner, "");
    let _ = write!(out, "{:pad$}{border}╰", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "╯{reset}\x1b[K");
    let _ = write!(
        out,
        "{:pad$}   {dim}Esc / Ctrl+C: cancel{reset}\x1b[K\x1b[J",
        ""
    );
    out
}

/// Short 3-2-1 lead-in before resuming audio so players can prepare their hands.
/// Returns `Ok(false)` if the player quits during the countdown.
fn countdown_solo(input: &mut Inputs, theme: Theme) -> Result<bool, String> {
    let color = crate::color_enabled();
    for n in (1..=3).rev() {
        let card = render_countdown_card(n, theme, input.terminal_size(), color);
        let mut out = io::stdout().lock();
        out.write_all(card.as_bytes())
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())?;
        let step_end = Instant::now() + Duration::from_millis(550);
        while Instant::now() < step_end {
            let batch = input
                .events(true, |_, _, _, _| {})
                .map_err(|e| e.to_string())?;
            if input.quit || batch.keys.contains(&KeyCode::Esc) {
                return Ok(false);
            }
            input.wait(Some(step_end.saturating_duration_since(Instant::now())));
        }
    }
    Ok(true)
}

pub fn countdown_devices(
    devices: &mut [Inputs; 2],
    mut display: Option<&mut crate::attach::Host>,
) -> Result<bool, String> {
    for n in (1..=3).rev() {
        let msg = format!("\x1b[2J\x1b[HCOUCH CO-OP · RESUMING IN {n}…");
        {
            let mut out = io::stdout().lock();
            write!(
                out,
                "\x1b[HCOUCH CO-OP · RESUMING IN {n}…\x1b[K\nGet ready!\x1b[K\x1b[J"
            )
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())?;
        }
        let step_end = Instant::now() + Duration::from_millis(550);
        while Instant::now() < step_end {
            if let Some(d) = &mut display {
                d.message(msg.as_bytes());
            }
            for d in &mut *devices {
                let batch = d.events(true, |_, _, _, _| {}).map_err(|e| e.to_string())?;
                if d.quit || batch.keys.contains(&KeyCode::Esc) {
                    return Ok(false);
                }
            }
            let rem = step_end.saturating_duration_since(Instant::now());
            let wait = if display.is_some() {
                rem.min(Duration::from_millis(60))
            } else {
                rem
            };
            wait_slice(devices, Some(wait));
        }
    }
    Ok(true)
}

fn render_pause_card(
    view: &PauseView<'_>,
    items: &[(String, Option<Choice>)],
    idx: usize,
    theme: Theme,
    size: (u16, u16),
    color: bool,
) -> String {
    let cols = usize::from(size.0).max(52);
    let rows = usize::from(size.1);
    let inner = 50usize;
    let total_w = inner + 2;
    let pad = cols.saturating_sub(total_w) / 2;
    let stealth = theme.is_stealth();
    let (border, accent, sel_ink, dim, reset) = if !color {
        ("", "", "", "", "")
    } else if stealth {
        ("\x1b[90m", "\x1b[1;32m", "\x1b[1;32m", "\x1b[2m", "\x1b[0m")
    } else {
        (
            theme.power_rail(),
            theme.particle_ink(),
            "\x1b[1;97m",
            "\x1b[2m",
            "\x1b[0m",
        )
    };

    let card_h = 9 + items.len();
    let top_pad = rows.saturating_sub(card_h) / 2;
    let mut out = String::with_capacity(1536);
    out.push_str("\x1b[H");
    for _ in 0..top_pad {
        out.push_str("\x1b[K\n");
    }

    // Top border
    let header_tag = if stealth {
        "SUSPENDED"
    } else if view.drill {
        "PRACTICE PAUSED"
    } else {
        "PAUSED"
    };
    let dashes = inner.saturating_sub(header_tag.chars().count() + 3);
    let _ = write!(out, "{:pad$}{border}╭─ {header_tag} ", "");
    for _ in 0..dashes {
        out.push('─');
    }
    let _ = writeln!(out, "╮{reset}\x1b[K");

    // Song title + track/mode + progress bar + live run stats
    let title = format!("  {}", clip_chars(view.song_title, inner - 4));
    pause_box_line(
        &mut out,
        pad,
        border,
        if color { "\x1b[1;97m" } else { "" },
        reset,
        inner,
        &title,
    );
    let sub = format!("  {}", clip_chars(view.heading, inner - 4));
    pause_box_line(&mut out, pad, border, dim, reset, inner, &sub);

    let pct = (view.now / view.total_len.max(0.01) * 100.0).clamp(0.0, 100.0);
    let prog = format!(
        "  {} / {}  [{}] {:>3.0}%",
        format_mmss(view.now),
        format_mmss(view.total_len),
        crate::results::eighth_bar(pct, 22),
        pct
    );
    pause_box_line(&mut out, pad, border, accent, reset, inner, &prog);

    let g = view.game;
    let acc_str = g
        .note_accuracy()
        .map_or_else(|| "—".into(), |a| format!("{a:.1}%"));
    let stats = format!(
        "  Score {} · Acc {} · Combo {} · Rock {}%",
        crate::results::format_commas(g.score),
        acc_str,
        g.streak,
        g.rock.percent()
    );
    pause_box_line(&mut out, pad, border, dim, reset, inner, &stats);

    // Divider
    let _ = write!(out, "{:pad$}{border}├", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "┤{reset}\x1b[K");

    // Menu options
    for (i, (label, _)) in items.iter().enumerate() {
        let active = i == idx;
        let line = if active {
            format!("  ▶ {label}")
        } else {
            format!("    {label}")
        };
        pause_box_line(
            &mut out,
            pad,
            border,
            if active { sel_ink } else { "" },
            reset,
            inner,
            &line,
        );
    }

    // Bottom border
    let _ = write!(out, "{:pad$}{border}╰", "");
    for _ in 0..inner {
        out.push('─');
    }
    let _ = writeln!(out, "╯{reset}\x1b[K");

    // Legend + Controls
    let legend = if stealth {
        "▓▓▓ sync   ok link   0x1 opt   ┃ hold"
    } else {
        "▄▄▄ strum   ◀◆▶ hopo   ✦✦✦ tap   ┃ hold"
    };
    let _ = writeln!(out, "{:pad$}     {dim}{legend}{reset}\x1b[K", "");
    let _ = write!(
        out,
        "{:pad$}  {dim}↑↓/strum: move · Enter/G: choose · Esc/R: resume{reset}\x1b[K\x1b[J",
        ""
    );
    out
}

fn pause_menu(
    input: &mut Inputs,
    view: PauseView<'_>,
    theme: &mut Theme,
) -> Result<Choice, String> {
    let build_items = |t: Theme| -> Vec<(String, Option<Choice>)> {
        let mut items = vec![("Resume".into(), Some(Choice::Resume))];
        if view.drill {
            items.push(("Retry riff".into(), Some(Choice::Retry)));
            items.push(("Return to song".into(), Some(Choice::Song)));
        } else {
            items.push(("Restart song".into(), Some(Choice::Restart)));
            if view.has_notes {
                items.push((
                    "Practice last 10 seconds (3 passes)".into(),
                    Some(Choice::Practice),
                ));
            }
        }
        items.push((format!("Theme: {}  [V]", t.name()), None));
        items.push((
            if view.library {
                "Back to library".into()
            } else {
                "End session".into()
            },
            Some(Choice::Leave),
        ));
        items
    };

    let color = crate::color_enabled();
    let mut items = build_items(*theme);
    let mut idx = 0;
    let mut redraw = true;
    loop {
        if redraw {
            let rendered =
                render_pause_card(&view, &items, idx, *theme, input.terminal_size(), color);
            let mut out = io::stdout().lock();
            out.write_all(rendered.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut actions = Vec::new();
        let batch = input
            .events(true, |_, before, held, dir| {
                let press = held.rising_edges(before);
                if let Some(d) = dir {
                    actions.push(if d { KeyCode::Down } else { KeyCode::Up });
                } else if press.contains(FretMask::GREEN) {
                    actions.push(KeyCode::Enter);
                } else if press.contains(FretMask::RED) {
                    actions.push(KeyCode::Esc);
                }
            })
            .map_err(|e| e.to_string())?;
        if input.quit {
            return Ok(Choice::Leave);
        }
        if batch.resized {
            redraw = true;
        }
        if batch.start_pressed {
            return Ok(Choice::Resume);
        }
        for k in actions.into_iter().chain(batch.keys) {
            match k {
                KeyCode::Up => idx = (idx + items.len() - 1) % items.len(),
                KeyCode::Down => idx = (idx + 1) % items.len(),
                KeyCode::Char('v' | 'V') => {
                    *theme = theme.next();
                    let _ = crate::settings::save_theme(*theme);
                    items = build_items(*theme);
                }
                KeyCode::Enter => {
                    if let Some(chosen) = items[idx].1 {
                        return Ok(chosen);
                    }
                    *theme = theme.next();
                    let _ = crate::settings::save_theme(*theme);
                    items = build_items(*theme);
                }
                KeyCode::Esc | KeyCode::Char('p' | 'P') => {
                    return Ok(Choice::Resume);
                }
                _ => continue,
            }
            redraw = true;
        }
        if !redraw {
            input.wait(None);
        }
    }
}

fn segment(
    audio: &SongAudio,
    seg: Segment<'_>,
    mut guitar: Option<&mut Inputs>,
    game: &mut Game,
    mut recorder: Option<&mut CastRecorder>,
) -> Result<Stop, String> {
    let Segment {
        notes,
        part,
        heading,
        song_title,
        start,
        end,
        theme,
    } = seg;
    let color = crate::color_enabled();
    let rate = scroll_rate()?;
    let mut scratch = BoardBuf::default();
    let mut record_buf = Vec::new();
    let mut title_bar = TitleBar::new();
    let mut title_buf = String::with_capacity(96);
    let mut fallback_size = crossterm::terminal::size().unwrap_or_default();
    let mut size_ticks = 0u32;
    let mut last_miss = game.miss_events();
    let mut last_wrong_strum = game.wrong_strum_events();
    let active_players = if guitar.is_some() {
        std::slice::from_ref(&part)
    } else {
        &[]
    };
    let stop = playback(audio, active_players, start, end, |tick| match tick {
        PlaybackTick::Waiting => {
            if let Some(guitar) = &mut guitar {
                let batch = guitar.events(false, |_, _, _, _| {})?;
                if guitar.quit {
                    return Ok(Some(Stop::Quit));
                }
                if batch.pause_pressed {
                    return Ok(Some(Stop::Paused(start)));
                }
            }
            Ok(None)
        }
        PlaybackTick::Frame {
            out,
            clock,
            now,
            mixer,
        } => {
            if let Some(guitar) = &mut guitar {
                let batch = guitar.events(false, |when, _, held, strum| {
                    let at = clock.song_time_at(when);
                    if at >= start {
                        game.input(notes, at, held, strum.is_some());
                    }
                })?;
                if guitar.quit {
                    return Ok(Some(Stop::Quit));
                }
                game.advance(notes, now);
                game.whammy(notes, now, guitar.whammy().unwrap_or(0));
                if batch.power_pressed {
                    game.activate(now);
                }
                mixer.set_muted(0, game.stem_muted);
                let misses_now = game.miss_events();
                let wrong_now = game.wrong_strum_events();
                if mixer.has_isolated_stem(0) {
                    if wrong_now > last_wrong_strum {
                        mixer.trigger_clunk();
                    }
                } else if misses_now > last_miss {
                    mixer.trigger_clunk();
                }
                last_miss = misses_now;
                last_wrong_strum = wrong_now;
                if game.failed() {
                    return Ok(Some(Stop::Failed));
                }
                if batch.pause_pressed {
                    return Ok(Some(Stop::Paused(now.max(start))));
                }
            }
            let (columns, height) = if let Some(g) = &guitar {
                g.terminal_size()
            } else {
                // Non-interactive preview has no crossterm event loop; refresh size ~2×/sec.
                size_ticks = size_ticks.wrapping_add(1);
                if size_ticks.is_multiple_of(30) {
                    fallback_size = crossterm::terminal::size().unwrap_or_default();
                }
                fallback_size
            };
            title_buf.clear();
            if theme.is_stealth() {
                title_buf.push_str("cargo build --release");
            } else if guitar.is_some() {
                let _ = write!(
                    title_buf,
                    "Fretline — {song_title} · ×{} · {} combo",
                    game.multiplier(),
                    game.streak
                );
            } else {
                let _ = write!(title_buf, "Fretline — {song_title} (preview)");
            }
            title_bar.set(out, &title_buf)?;
            let view = HighwayView {
                color,
                theme,
                rows_per_second: rate,
                columns: columns.into(),
                height: height.into(),
            };
            let hud = guitar.as_ref().map(|g| PlayerHud {
                game: &*game,
                held: g.held(),
                hint: g.hint(),
                whammy: g.whammy(),
            });
            if let Some(rec) = &mut recorder {
                record_buf.clear();
                frame(
                    &mut record_buf,
                    &mut scratch,
                    notes,
                    now,
                    heading,
                    hud,
                    view,
                )?;
                rec.record(&record_buf)?;
                out.write_all(&record_buf)?;
                out.flush()?;
            } else {
                frame(out, &mut scratch, notes, now, heading, hud, view)?;
            }
            Ok(None)
        }
    })?;
    if matches!(stop, Stop::Finished) && guitar.is_some() {
        game.advance(notes, f64::INFINITY);
        if game.failed() {
            return Ok(Stop::Failed);
        }
    }
    Ok(stop)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pause_and_countdown_cards_keep_aligned_box_widths() {
        let mut g = Game::default();
        g.score = 4375;
        g.hits = 31;
        g.streak = 31;
        let view = PauseView {
            song_title: "Through the Fire and Flames",
            heading: "Lead Guitar · Expert · Standard",
            now: 42.0,
            total_len: 195.0,
            game: &g,
            drill: false,
            has_notes: true,
            library: true,
        };
        let items = vec![
            ("Resume".into(), Some(Choice::Resume)),
            ("Restart song".into(), Some(Choice::Restart)),
            ("Theme: Synthwave  [V]".into(), None),
            ("Back to library".into(), Some(Choice::Leave)),
        ];
        let pause = render_pause_card(&view, &items, 1, Theme::Synthwave, (80, 24), false);
        assert!(pause.contains("0:42 / 3:15") && pause.contains("▶ Restart song"));
        assert!(pause.contains("Score 4,375 · Acc 100.0% · Combo 31"));
        for line in pause.lines() {
            let trimmed = line.trim_end_matches("\x1b[K").trim_start();
            if trimmed.starts_with('╭')
                || trimmed.starts_with('├')
                || trimmed.starts_with('│')
                || trimmed.starts_with('╰')
            {
                assert_eq!(
                    trimmed.chars().count(),
                    52,
                    "misaligned pause row: {trimmed:?}"
                );
            }
        }

        for n in 1..=3 {
            let cd = render_countdown_card(n, Theme::Default, (80, 24), false);
            assert!(cd.contains(&format!("Resuming in {n}")));
            for line in cd.lines() {
                let trimmed = line.trim_end_matches("\x1b[K").trim_start();
                if trimmed.starts_with('╭') || trimmed.starts_with('│') || trimmed.starts_with('╰')
                {
                    assert_eq!(
                        trimmed.chars().count(),
                        28,
                        "misaligned countdown row: {trimmed:?}"
                    );
                }
            }
        }
    }
}

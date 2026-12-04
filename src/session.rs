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
    chart::{Chart, SongSection, TempoMap, apply_song_ini, calibrated_timeline, sections_timeline},
    game::{Game, Mode, Note},
    input::{Inputs, wait_slice},
    instrument::{FretMask, Selection},
    playback::{DirectScreen, PlaybackTick, Stop, playback},
    record::{CastRecorder, TitleBar},
    render::{BoardBuf, HighwayView, PlayerHud, frame, scroll_rate},
    results::{GHOST_BUCKETS, PbGhost, ResultCard, ResultsAction},
    theme::Theme,
};

#[derive(Default)]
pub struct PlayOptions {
    pub theme: Option<Theme>,
    pub record: Option<PathBuf>,
    pub speed: Option<u8>,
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
        sections: raw_sections,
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
    let song_end = notes.last().map_or(0.0, |n| n.visible_until);
    let song_sections = sections_timeline(&tempo, &raw_sections, song_end);
    if let Some(r) = riff {
        notes.retain(|n| (r.start..r.end).contains(&n.at));
        if notes.is_empty() {
            return Err("no note heads in that loop on this difficulty".into());
        }
        for n in &mut notes {
            n.clamp_ends(r.end);
        }
    }
    let cli_speed = f64::from(opts.speed.unwrap_or(100)) / 100.0;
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
        && opts.speed.is_none()
        && let Some(input) = &mut guitar
    {
        last_card = full_session(
            hash,
            &audio,
            &tempo,
            &notes,
            &song_sections,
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
            let speed_tag = if (cli_speed - 1.0).abs() > 1e-3 {
                format!(" · {}%", opts.speed.unwrap_or(100))
            } else {
                String::new()
            };
            let heading = riff.map_or_else(
                || format!("{choice}{speed_tag}"),
                |r| format!("{choice}   LOOP {pass}/{}{speed_tag}", r.passes),
            );
            let card = play_pass(
                &audio,
                &tempo,
                &notes,
                &song_sections,
                choice.part,
                &heading,
                guitar.as_mut(),
                riff,
                cli_speed,
                false,
                crate::settings::mode()?,
                &mut active_theme,
                &song_title,
                None,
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
    play_selected_inner(dir, stream, preloaded, choice, guitar, None).map(|r| r.map(|(c, _)| c))
}

/// Play one song inside a multi-song setlist. Returns `Some((card, continue_setlist))` or `None` if quit.
pub fn play_setlist_song(
    dir: &Path,
    stream: Option<&str>,
    preloaded: Option<&Chart>,
    choice: Selection,
    guitar: &mut Inputs,
    setlist_tag: &str,
) -> Result<Option<(ResultCard, bool)>, String> {
    play_selected_inner(dir, stream, preloaded, choice, guitar, Some(setlist_tag))
}

fn play_selected_inner(
    dir: &Path,
    stream: Option<&str>,
    preloaded: Option<&Chart>,
    choice: Selection,
    guitar: &mut Inputs,
    setlist_tag: Option<&str>,
) -> Result<Option<(ResultCard, bool)>, String> {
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
    let song_end = notes.last().map_or(0.0, |n| n.visible_until);
    let song_sections = sections_timeline(&tempo, &chart.sections, song_end);
    let audio = SongAudio::for_library(dir, stream)?;
    let theme = crate::settings::theme()?;
    let title = chart.meta.name.as_deref().unwrap_or("Fretline").to_owned();
    if let Some(tag) = setlist_tag {
        let mode = crate::settings::mode()?;
        let key = crate::results::key_from_hash(chart.hash, choice, mode);
        let pb_ghost = crate::results::read_ghost(&key);
        let heading = format!("{tag} · {choice} · {}", mode.name());
        let mut active_theme = theme;
        let Some(card) = play_pass(
            &audio,
            &tempo,
            &notes,
            &song_sections,
            choice.part,
            &heading,
            Some(guitar),
            None,
            1.0,
            true,
            mode,
            &mut active_theme,
            &title,
            pb_ghost.as_ref(),
            None,
        )?
        else {
            return Ok(None);
        };
        let action = crate::results::screen(
            guitar,
            &card,
            &key,
            &title,
            &format!("{tag} · {choice}"),
            true,
            active_theme,
        )?;
        let keep_going = !matches!(action, ResultsAction::Exit) && !guitar.quit;
        return Ok(Some((card, keep_going)));
    }
    full_session(
        chart.hash,
        &audio,
        &tempo,
        &notes,
        &song_sections,
        choice,
        guitar,
        true,
        theme,
        &title,
        None,
    )
    .map(|opt| opt.map(|c| (c, false)))
}

#[allow(clippy::too_many_arguments)]
fn full_session(
    chart_hash: u64,
    audio: &SongAudio,
    tempo: &TempoMap,
    notes: &[Note],
    sections: &[SongSection],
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
        let pb_ghost = crate::results::read_ghost(&key);
        let Some(card) = play_pass(
            audio,
            tempo,
            notes,
            sections,
            choice.part,
            &heading,
            Some(guitar),
            None,
            1.0,
            library,
            mode,
            &mut theme,
            song_title,
            pb_ghost.as_ref(),
            recorder.as_deref_mut(),
        )?
        else {
            return Ok(None);
        };
        match crate::results::screen(
            guitar,
            &card,
            &key,
            song_title,
            &choice.to_string(),
            library,
            theme,
        )? {
            ResultsAction::Exit => return Ok(Some(card)),
            ResultsAction::Retry => continue,
            ResultsAction::PracticeWeakest(sec) => {
                let drill_riff = Riff {
                    start: sec.start,
                    end: sec.end,
                    passes: 3,
                };
                for pass in 1..=3 {
                    let drill_heading =
                        format!("{choice}   PRACTICE {pass}/3 · {} · 75%", sec.name);
                    let res = play_pass(
                        audio,
                        tempo,
                        notes,
                        sections,
                        choice.part,
                        &drill_heading,
                        Some(guitar),
                        Some(drill_riff),
                        0.75,
                        library,
                        mode,
                        &mut theme,
                        song_title,
                        None,
                        None,
                    )?;
                    if res.is_none() {
                        break;
                    }
                }
                if guitar.quit {
                    return Ok(Some(card));
                }
            }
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
    speed: f64,
    theme: Theme,
    pb_ghost: Option<&'a PbGhost>,
    song_len: f64,
}

#[allow(clippy::too_many_arguments)]
fn play_pass(
    audio: &SongAudio,
    tempo: &TempoMap,
    notes: &[Note],
    sections: &[SongSection],
    part: crate::Instrument,
    heading: &str,
    mut guitar: Option<&mut Inputs>,
    riff: Option<Riff>,
    base_speed: f64,
    library: bool,
    mode: Mode,
    theme: &mut Theme,
    song_title: &str,
    pb_ghost: Option<&PbGhost>,
    mut recorder: Option<&mut CastRecorder>,
) -> Result<Option<ResultCard>, String> {
    let begin = riff.map_or(0., |r| r.start);
    let end = riff.map(|r| r.end);
    let song_len = end
        .unwrap_or_else(|| notes.last().map_or(0., |n| n.visible_until))
        .max(1.0);
    let fail_enabled = guitar.is_some()
        && riff.is_none()
        && (base_speed - 1.0).abs() < 1e-3
        && crate::settings::fail_enabled()?;
    let mut song_at = begin;
    let mut game = Game::new(mode, tempo.clone());
    game.practice = riff.is_some() || (base_speed - 1.0).abs() > 1e-3;
    game.fail_enabled = fail_enabled;
    let mut practiced = game.practice;
    let mut ghost_samples = [0u64; GHOST_BUCKETS];
    let mut ghost_filled = 0usize;
    if let Some(g) = &mut guitar {
        g.clear_keys();
    }
    let mut practice: Option<Drill> = None;
    let mut last_drill_speed: u8 = 75;
    loop {
        let result = if let Some(d) = &mut practice {
            let speed_note = if d.speed_pct < 100 {
                format!(" · {}%", d.speed_pct)
            } else {
                String::new()
            };
            let label = format!(
                "{heading}   PRACTICE {}/3 · {}{speed_note}",
                d.pass, d.label
            );
            segment(
                audio,
                Segment {
                    notes: &d.notes,
                    part,
                    heading: &label,
                    song_title,
                    start: d.at,
                    end: Some(d.end),
                    speed: f64::from(d.speed_pct) / 100.0,
                    theme: *theme,
                    pb_ghost: None,
                    song_len,
                },
                guitar.as_deref_mut(),
                &mut d.game,
                None,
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
                    speed: base_speed,
                    theme: *theme,
                    pb_ghost: (!practiced).then_some(pb_ghost).flatten(),
                    song_len,
                },
                guitar.as_deref_mut(),
                &mut game,
                Some((&mut ghost_samples, &mut ghost_filled)),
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
                    let eligible = !practiced && !game.failed();
                    let ghost = if eligible {
                        while ghost_filled < GHOST_BUCKETS {
                            ghost_samples[ghost_filled] = game.score;
                            ghost_filled += 1;
                        }
                        Some(PbGhost {
                            duration: song_len,
                            scores: ghost_samples.to_vec(),
                        })
                    } else {
                        None
                    };
                    let weakest = crate::results::weakest_section(sections, &game.note_results);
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
                        eligible,
                        points: game.score,
                        best: game.best_combo,
                        hit_offsets_ms: game.hit_offsets_ms,
                        weakest_section: weakest,
                        ghost,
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
                let mut drill_speed = practice.as_ref().map_or(last_drill_speed, |d| d.speed_pct);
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
                        has_sections: !sections.is_empty(),
                        library,
                    },
                    &mut drill_speed,
                    theme,
                )?;
                if let Some(d) = &mut practice
                    && d.speed_pct != drill_speed
                {
                    d.speed_pct = drill_speed;
                    last_drill_speed = drill_speed;
                    d.restart();
                }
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
                        game.practice = riff.is_some() || (base_speed - 1.0).abs() > 1e-3;
                        game.fail_enabled = fail_enabled;
                        practiced = game.practice;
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
                        last_drill_speed = drill_speed;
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
                            speed_pct: drill_speed,
                            label: "Last 10s".into(),
                            game: Game::new(game.mode, tempo.clone()),
                        };
                        d.restart();
                        practice = Some(d);
                    }
                    Choice::PickSection => {
                        if let Some((sec_idx, picked_speed)) =
                            section_picker(input, song_title, sections, drill_speed, *theme)?
                        {
                            let sec = &sections[sec_idx];
                            let s_left = notes.partition_point(|n| n.at < sec.start);
                            let s_right = notes.partition_point(|n| n.at < sec.end);
                            let mut excerpt = notes[s_left..s_right].to_vec();
                            for n in &mut excerpt {
                                n.clamp_ends(sec.end);
                            }
                            practiced = true;
                            last_drill_speed = picked_speed;
                            input.clear_keys();
                            let mut d = Drill {
                                notes: excerpt,
                                begin: sec.start,
                                end: sec.end,
                                at: sec.start,
                                pass: 1,
                                speed_pct: picked_speed,
                                label: sec.name.clone(),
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
}

struct Drill {
    notes: Vec<Note>,
    begin: f64,
    end: f64,
    at: f64,
    pass: u8,
    speed_pct: u8,
    label: String,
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

fn next_practice_speed(current: u8) -> u8 {
    match current {
        100 => 85,
        85 => 75,
        75 => 50,
        _ => 100,
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Choice {
    Resume,
    Restart,
    Practice,
    PickSection,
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
    has_sections: bool,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum PauseItem {
    Action(Choice),
    CycleSpeed,
    CycleTheme,
    ToggleVisualizer,
}

fn render_pause_card(
    view: &PauseView<'_>,
    items: &[(String, PauseItem)],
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
        "▄▄▄ strum   ⢠⣤⡄ hopo   ⣀✦⣀ tap   ┃ hold"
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
    drill_speed: &mut u8,
    theme: &mut Theme,
) -> Result<Choice, String> {
    let mut visualizer = crate::settings::visualizer_enabled().unwrap_or(true);
    let build_items = |t: Theme, spd: u8, vis: bool| -> Vec<(String, PauseItem)> {
        let mut items = vec![("Resume".into(), PauseItem::Action(Choice::Resume))];
        if view.drill {
            items.push(("Retry riff".into(), PauseItem::Action(Choice::Retry)));
            items.push((
                format!("Practice speed: {spd}%  [S]"),
                PauseItem::CycleSpeed,
            ));
            if view.has_sections {
                items.push((
                    "Practice another section…".into(),
                    PauseItem::Action(Choice::PickSection),
                ));
            }
            items.push(("Return to song".into(), PauseItem::Action(Choice::Song)));
        } else {
            items.push(("Restart song".into(), PauseItem::Action(Choice::Restart)));
            if view.has_notes {
                items.push((
                    format!("Practice last 10s ({spd}%, 3 passes)"),
                    PauseItem::Action(Choice::Practice),
                ));
            }
            if view.has_sections {
                items.push((
                    "Practice a section…".into(),
                    PauseItem::Action(Choice::PickSection),
                ));
            }
            if view.has_notes || view.has_sections {
                items.push((
                    format!("Practice speed: {spd}%  [S]"),
                    PauseItem::CycleSpeed,
                ));
            }
        }
        items.push((format!("Theme: {}  [V]", t.name()), PauseItem::CycleTheme));
        items.push((
            format!("Audio visualizer: {}  [E]", if vis { "ON" } else { "OFF" }),
            PauseItem::ToggleVisualizer,
        ));
        items.push((
            if view.library {
                "Back to library".into()
            } else {
                "End session".into()
            },
            PauseItem::Action(Choice::Leave),
        ));
        items
    };

    let color = crate::color_enabled();
    let mut items = build_items(*theme, *drill_speed, visualizer);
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
                KeyCode::Char('s' | 'S') => {
                    *drill_speed = next_practice_speed(*drill_speed);
                    items = build_items(*theme, *drill_speed, visualizer);
                }
                KeyCode::Char('v' | 'V') => {
                    *theme = theme.next();
                    let _ = crate::settings::save_theme(*theme);
                    items = build_items(*theme, *drill_speed, visualizer);
                }
                KeyCode::Char('e' | 'E') => {
                    visualizer = !visualizer;
                    let _ = crate::settings::save_visualizer(visualizer);
                    items = build_items(*theme, *drill_speed, visualizer);
                }
                KeyCode::Enter => match items[idx].1 {
                    PauseItem::Action(chosen) => return Ok(chosen),
                    PauseItem::CycleSpeed => {
                        *drill_speed = next_practice_speed(*drill_speed);
                        items = build_items(*theme, *drill_speed, visualizer);
                    }
                    PauseItem::CycleTheme => {
                        *theme = theme.next();
                        let _ = crate::settings::save_theme(*theme);
                        items = build_items(*theme, *drill_speed, visualizer);
                    }
                    PauseItem::ToggleVisualizer => {
                        visualizer = !visualizer;
                        let _ = crate::settings::save_visualizer(visualizer);
                        items = build_items(*theme, *drill_speed, visualizer);
                    }
                },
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

fn section_picker(
    input: &mut Inputs,
    song_title: &str,
    sections: &[SongSection],
    initial_speed: u8,
    theme: Theme,
) -> Result<Option<(usize, u8)>, String> {
    if sections.is_empty() {
        return Ok(None);
    }
    let color = crate::color_enabled();
    let mut idx = 0usize;
    let mut speed_pct = initial_speed;
    let mut redraw = true;
    loop {
        if redraw {
            let (cols_u16, rows_u16) = input.terminal_size();
            let cols = usize::from(cols_u16).max(52);
            let rows = usize::from(rows_u16).max(14);
            let inner = 50usize;
            let pad = cols.saturating_sub(inner + 2) / 2;
            let page_rows = rows.saturating_sub(9).clamp(4, 12);
            let start = idx
                .saturating_sub(page_rows / 2)
                .min(sections.len().saturating_sub(page_rows));
            let visible_count = sections.len().min(page_rows);
            let top_pad = rows.saturating_sub(visible_count + 7) / 2;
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
            let mut out = String::with_capacity(1536);
            out.push_str("\x1b[H");
            for _ in 0..top_pad {
                out.push_str("\x1b[K\n");
            }
            let header = format!("PRACTICE SECTION · {speed_pct}%");
            let dashes = inner.saturating_sub(header.chars().count() + 3);
            let _ = write!(out, "{:pad$}{border}╭─ {header} ", "");
            for _ in 0..dashes {
                out.push('─');
            }
            let _ = writeln!(out, "╮{reset}\x1b[K");
            let title = format!("  {}", clip_chars(song_title, inner - 4));
            pause_box_line(&mut out, pad, border, accent, reset, inner, &title);
            let _ = write!(out, "{:pad$}{border}├", "");
            for _ in 0..inner {
                out.push('─');
            }
            let _ = writeln!(out, "┤{reset}\x1b[K");
            for (i, sec) in sections.iter().enumerate().skip(start).take(visible_count) {
                let active = i == idx;
                let span = format!("{}-{}", format_mmss(sec.start), format_mmss(sec.end));
                let name = clip_chars(&sec.name, inner.saturating_sub(span.len() + 6));
                let row_str = format!(
                    "  {} {:<w$} {span}",
                    if active { "▶" } else { " " },
                    name,
                    w = inner.saturating_sub(span.len() + 6)
                );
                pause_box_line(
                    &mut out,
                    pad,
                    border,
                    if active { sel_ink } else { "" },
                    reset,
                    inner,
                    &row_str,
                );
            }
            let _ = write!(out, "{:pad$}{border}╰", "");
            for _ in 0..inner {
                out.push('─');
            }
            let _ = writeln!(out, "╯{reset}\x1b[K");
            let _ = write!(
                out,
                "{:pad$}  {dim}↑↓: section · S: speed ({speed_pct}%) · Enter/G: start · Esc/R: back{reset}\x1b[K\x1b[J",
                ""
            );
            let mut stdout = io::stdout().lock();
            stdout
                .write_all(out.as_bytes())
                .and_then(|()| stdout.flush())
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
                } else if press.contains(FretMask::YELLOW) {
                    actions.push(KeyCode::Char('s'));
                }
            })
            .map_err(|e| e.to_string())?;
        if input.quit {
            return Ok(None);
        }
        if batch.resized {
            redraw = true;
        }
        for k in actions.into_iter().chain(batch.keys) {
            match k {
                KeyCode::Up => idx = (idx + sections.len() - 1) % sections.len(),
                KeyCode::Down => idx = (idx + 1) % sections.len(),
                KeyCode::Char('s' | 'S') => speed_pct = next_practice_speed(speed_pct),
                KeyCode::Enter => return Ok(Some((idx, speed_pct))),
                KeyCode::Esc => return Ok(None),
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
    mut ghost_rec: Option<(&mut [u64; GHOST_BUCKETS], &mut usize)>,
    mut recorder: Option<&mut CastRecorder>,
) -> Result<Stop, String> {
    let Segment {
        notes,
        part,
        heading,
        song_title,
        start,
        end,
        speed,
        theme,
        pb_ghost,
        song_len,
    } = seg;
    let color = crate::color_enabled();
    let rate = scroll_rate()?;
    let vis_enabled = crate::settings::visualizer_enabled().unwrap_or(true);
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
    let stop = playback(
        audio,
        active_players,
        start,
        end,
        speed,
        |tick| match tick {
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
                    let whammy_depth = guitar.whammy().unwrap_or(0);
                    game.whammy(notes, now, whammy_depth);
                    if batch.power_pressed {
                        game.activate(now);
                    }
                    mixer.set_muted(0, game.stem_muted);
                    mixer.set_whammy(
                        0,
                        if game.is_holding_any() {
                            whammy_depth
                        } else {
                            0
                        },
                    );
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
                if let Some((samples, filled)) = &mut ghost_rec
                    && song_len > 0.0
                    && now >= 0.0
                {
                    let target_bucket = (((now / song_len).clamp(0.0, 1.0) * GHOST_BUCKETS as f64)
                        .floor() as usize)
                        .min(GHOST_BUCKETS);
                    while **filled < target_bucket {
                        samples[**filled] = game.score;
                        **filled += 1;
                    }
                }
                let pb_delta = if !game.practice
                    && let Some(ghost) = pb_ghost
                    && let Some(target) = ghost.score_at(now)
                {
                    Some(game.score as i64 - target as i64)
                } else {
                    None
                };
                let view = HighwayView {
                    color,
                    theme,
                    rows_per_second: rate,
                    columns: columns.into(),
                    height: height.into(),
                    spectrum: if vis_enabled { mixer.spectrum() } else { None },
                };
                let hud = guitar.as_ref().map(|g| PlayerHud {
                    game: &*game,
                    held: g.held(),
                    hint: g.hint(),
                    whammy: g.whammy(),
                    pb_delta,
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
        },
    )?;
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
            has_sections: true,
            library: true,
        };
        let items = vec![
            ("Resume".into(), PauseItem::Action(Choice::Resume)),
            ("Restart song".into(), PauseItem::Action(Choice::Restart)),
            ("Theme: Synthwave  [V]".into(), PauseItem::CycleTheme),
            ("Back to library".into(), PauseItem::Action(Choice::Leave)),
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

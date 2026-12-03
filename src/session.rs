//! Solo playback, practice drill, pause menu, and resume countdown.
use std::{
    fmt::Write as _,
    io::{self, IsTerminal, Write},
    path::Path,
    time::{Duration, Instant},
};

use crossterm::event::KeyCode;

use crate::{
    DIFFICULTIES, Instrument, Riff,
    audio::SongAudio,
    chart::{Chart, TempoMap, calibrated_timeline},
    game::{Game, Mode, Note},
    input::{Inputs, wait_slice},
    instrument::{FretMask, Selection},
    playback::{DirectScreen, PlaybackTick, Stop, playback},
    render::{BoardBuf, HighwayView, PlayerHud, frame, scroll_rate},
    results::ResultCard,
};

pub fn run(
    dir: &Path,
    playable: bool,
    part: Option<Instrument>,
    level: Option<&str>,
    riff: Option<Riff>,
) -> Result<(), String> {
    let Chart {
        tracks,
        timing,
        hash,
        ..
    } = crate::chart::load_chart(dir)?;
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
    let audio = SongAudio::discover(dir)?;
    let mut guitar = playable
        .then(Inputs::connect)
        .transpose()
        .map_err(|e| e.to_string())?;
    let _screen = DirectScreen::enter().map_err(|e| e.to_string())?;
    if riff.is_none()
        && let Some(input) = &mut guitar
    {
        full_session(hash, &audio, &tempo, &notes, choice, input, false)?;
        return Ok(());
    }
    for pass in 1..=riff.map_or(1, |r| r.passes) {
        let heading = riff.map_or_else(
            || choice.to_string(),
            |r| format!("{choice}   LOOP {pass}/{}", r.passes),
        );
        if play_pass(
            &audio,
            &tempo,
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
    full_session(chart.hash, &audio, &tempo, &notes, choice, guitar, true)
}

fn full_session(
    chart_hash: u64,
    audio: &SongAudio,
    tempo: &TempoMap,
    notes: &[Note],
    choice: Selection,
    guitar: &mut Inputs,
    library: bool,
) -> Result<Option<ResultCard>, String> {
    let mode = crate::settings::mode()?;
    let key = crate::results::key_from_hash(chart_hash, choice, mode);
    let heading = format!("{choice} · {}", mode.name());
    loop {
        let Some(card) = play_pass(
            audio,
            tempo,
            notes,
            &heading,
            Some(guitar),
            None,
            library,
            mode,
        )?
        else {
            return Ok(None);
        };
        if !crate::results::screen(guitar, &card, &key, &choice.to_string(), library)? {
            return Ok(Some(card));
        }
    }
}

struct Segment<'a> {
    notes: &'a [Note],
    heading: &'a str,
    start: f64,
    end: Option<f64>,
}

#[allow(clippy::too_many_arguments)]
fn play_pass(
    audio: &SongAudio,
    tempo: &TempoMap,
    notes: &[Note],
    heading: &str,
    mut guitar: Option<&mut Inputs>,
    riff: Option<Riff>,
    library: bool,
    mode: Mode,
) -> Result<Option<ResultCard>, String> {
    let begin = riff.map_or(0., |r| r.start);
    let end = riff.map(|r| r.end);
    let mut song_at = begin;
    let mut game = Game::new(mode, tempo.clone());
    game.practice = riff.is_some();
    game.fail_enabled = guitar.is_some() && riff.is_none() && crate::settings::fail_enabled()?;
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
                        if let Some(input) = guitar.as_deref_mut() {
                            if !countdown_solo(input)? {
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
                    Choice::Resume => {
                        if !countdown_solo(input)? {
                            return Ok(None);
                        }
                        input.clear_keys();
                        if let Some(d) = &mut practice {
                            d.game.sync_frets(d.at, input.held());
                        } else {
                            game.sync_frets(song_at, input.held());
                        }
                    }
                    Choice::Retry => {
                        input.clear_keys();
                        practice.as_mut().unwrap().restart();
                    }
                    Choice::Song => {
                        practice = None;
                        if !countdown_solo(input)? {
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

#[derive(Clone, Copy)]
enum Choice {
    Resume,
    Practice,
    Retry,
    Song,
    Leave,
}

/// Short 3-2-1 lead-in before resuming audio so players can prepare their hands.
/// Returns `Ok(false)` if the player quits during the countdown.
fn countdown_solo(input: &mut Inputs) -> Result<bool, String> {
    for n in (1..=3).rev() {
        let mut out = io::stdout().lock();
        write!(
            out,
            "\x1b[HRESUMING IN {n}…\x1b[K\nGet ready! (Esc/Ctrl+C cancels)\x1b[K\x1b[J"
        )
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

fn pause_menu(
    input: &mut Inputs,
    now: f64,
    drill: bool,
    has_notes: bool,
    library: bool,
) -> Result<Choice, String> {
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
    let mut screen = String::with_capacity(512);
    loop {
        if redraw {
            screen.clear();
            let _ = writeln!(screen, "\x1b[HFRETLINE / PAUSED   {now:.2}s\x1b[K\n\x1b[K");
            for (i, (name, _)) in items.iter().enumerate() {
                let _ = writeln!(screen, "{} {name}\x1b[K", if i == idx { "▶" } else { " " });
            }
            if !drill && !has_notes {
                screen.push_str("\nNo notes in the last 10 seconds yet.\x1b[K\n");
            }
            screen.push_str("\n↑↓/strum: move   Enter/green: choose   Esc/red: resume\x1b[K\x1b[J");
            let mut out = io::stdout().lock();
            out.write_all(screen.as_bytes())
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
                KeyCode::Enter => return Ok(items[idx].1),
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
) -> Result<Stop, String> {
    let Segment {
        notes,
        heading,
        start,
        end,
    } = seg;
    let color = crate::color_enabled();
    let rate = scroll_rate()?;
    let mut scratch = BoardBuf::default();
    let mut fallback_size = crossterm::terminal::size().unwrap_or_default();
    let mut size_ticks = 0u32;
    let stop = playback(audio, start, end, |tick| match tick {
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
        PlaybackTick::Frame { out, clock, now } => {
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
            frame(
                out,
                &mut scratch,
                notes,
                now,
                heading,
                guitar.as_ref().map(|g| PlayerHud {
                    game: &*game,
                    held: g.held(),
                    hint: g.hint(),
                    whammy: g.whammy(),
                }),
                HighwayView {
                    color,
                    rows_per_second: rate,
                    columns: columns.into(),
                    height: height.into(),
                },
            )?;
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

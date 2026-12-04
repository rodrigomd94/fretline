use super::{BoardBuf, BoardLayout, PlayerHud, board, scroll_rate};
use crate::{
    audio::SongAudio,
    chart::timeline,
    game::{Game, Mode, Note},
    input::{CouchInputs, CouchKind, Inputs, wait_slice},
    instrument::{FretMask, Selection},
    playback::{ClockAnchor, PlaybackTick, Stop, playback},
    theme::Theme,
};
use crossterm::event::KeyCode;
use std::{
    fmt::Write as _,
    io::{self, Write},
    path::Path,
    time::Duration,
};

const MIN_SIZE: (u16, u16) = (72, 12);

const fn fits((w, h): (u16, u16)) -> bool {
    w >= MIN_SIZE.0 && h >= MIN_SIZE.1
}

struct Player {
    device: String,
    choice: Selection,
    notes: Vec<Note>,
    game: Game,
}

impl Player {
    fn step(
        &mut self,
        input: &mut Inputs,
        clock: ClockAnchor,
        now: f64,
        start: f64,
    ) -> io::Result<bool> {
        let batch = input.events(false, |when, _, held, strum| {
            let at = clock.song_time_at(when);
            if at >= start {
                self.game.input(&self.notes, at, held, strum.is_some());
            }
        })?;
        self.game.advance(&self.notes, now);
        self.game
            .whammy(&self.notes, now, input.whammy().unwrap_or(0));
        if batch.power_pressed {
            self.game.activate(now);
        }
        Ok(batch.pause_pressed)
    }
}

fn band(players: &[Player; 2]) -> u64 {
    players[0].game.score + players[1].game.score
}

fn battle_bar(p1: u64, p2: u64) -> String {
    let diff = p1 as i64 - p2 as i64;
    let scale = (p1.max(p2) / 4).max(1000) as f64;
    let norm = (diff as f64 / scale).clamp(-1.0, 1.0);
    // 11 slots: 0..=10, where 5 is center, 0 is full P1 lead, 10 is full P2 lead.
    let marker = (5.0 - norm * 5.0).round().clamp(0.0, 10.0) as usize;
    let mut bar = String::with_capacity(32);
    bar.push_str("P1 ◀");
    for slot in 0..11 {
        if slot == marker {
            bar.push('●');
        } else if slot == 5 {
            bar.push('│');
        } else {
            bar.push('━');
        }
    }
    bar.push_str("▶ P2  ");
    if diff > 0 {
        let _ = write!(bar, "P1 +{}", crate::results::format_commas(diff as u64));
    } else if diff < 0 {
        let _ = write!(bar, "P2 +{}", crate::results::format_commas((-diff) as u64));
    } else {
        bar.push_str("TIE");
    }
    bar
}

fn write_colored_battle_header(
    out: &mut impl Write,
    p1: u64,
    p2: u64,
    now: f64,
    w: usize,
) -> io::Result<()> {
    let diff = p1 as i64 - p2 as i64;
    let scale = (p1.max(p2) / 4).max(1000) as f64;
    let norm = (diff as f64 / scale).clamp(-1.0, 1.0);

    // Center the tie marker `│` directly above the vertical divider (column `mid = w / 2`).
    let mid = w / 2;
    let half = (w / 5).clamp(5, 20).min(mid.saturating_sub(14).max(5));
    let slots = half * 2 + 1;
    let bar_start = mid.saturating_sub(half).max(1);
    let split = ((slots as f64) * (0.5 + norm * 0.42))
        .round()
        .clamp(1.0, (slots - 1) as f64) as usize;

    // Clear row 1 first, then place left title, centered bar, and right status cleanly.
    out.write_all(b"\x1b[1;1H\x1b[2K")?;

    // Far left: Battle badge (only if it won't collide with P1 label before bar).
    let p1_label = if diff > 0 {
        format!("P1 +{}", crate::results::format_commas(diff as u64))
    } else {
        "P1".to_string()
    };
    let p2_label = if diff < 0 {
        format!("P2 +{}", crate::results::format_commas((-diff) as u64))
    } else if diff == 0 {
        "P2 · TIE".to_string()
    } else {
        "P2".to_string()
    };

    let p1_col = bar_start
        .saturating_sub(p1_label.chars().count() + 1)
        .max(1);
    if p1_col > 11 {
        out.write_all(b"\x1b[1;2H\x1b[1;93m\xe2\x9a\x94 BATTLE\x1b[0m")?;
    }
    write!(out, "\x1b[1;{p1_col}H\x1b[1;96m{p1_label}\x1b[0m")?;

    // Centered tug-of-war bar: cyan left, white tie tick at exact `mid`, magenta right.
    write!(out, "\x1b[1;{bar_start}H")?;
    for i in 0..slots {
        if i == half {
            out.write_all(b"\x1b[1;97m\xe2\x94\x82\x1b[0m")?; // │
        } else if i < split {
            out.write_all(b"\x1b[1;96m\xe2\x96\x88\x1b[0m")?; // █ cyan
        } else {
            out.write_all(b"\x1b[1;95m\xe2\x96\x88\x1b[0m")?; // █ magenta
        }
    }

    let p2_col = bar_start + slots + 1;
    let p2_ink = if diff == 0 {
        "\x1b[1;93m"
    } else {
        "\x1b[1;95m"
    };
    if p2_col + p2_label.chars().count() <= w {
        write!(out, "\x1b[1;{p2_col}H{p2_ink}{p2_label}\x1b[0m")?;
    }

    let right_text = format!("{now:.2}s  P/Esc: pause");
    let right_len = right_text.chars().count();
    let right_col = w.saturating_sub(right_len);
    if right_col > p2_col + p2_label.chars().count() + 1 {
        write!(out, "\x1b[1;{right_col}H\x1b[90m{right_text}\x1b[0m")?;
    }
    Ok(())
}

pub fn play_couch(
    dir: &Path,
    stream: Option<&str>,
    choices: &[Selection],
    inputs: &mut Inputs,
) -> Result<Option<String>, String> {
    let mut display = crate::attach::Host::open().ok();
    CouchInputs::session(inputs, |pool| {
        let Some(setup) = pool.setup(choices, display.as_mut())? else {
            return Ok(None);
        };
        let tracks = setup.tracks;
        let kind = setup.kind;
        pool.play(setup, |devices, names| {
            run(dir, stream, tracks, kind, devices, names, display.as_mut())
        })
    })
}

fn run(
    dir: &Path,
    stream: Option<&str>,
    choices: [Selection; 2],
    kind: CouchKind,
    devices: &mut [Inputs; 2],
    names: [String; 2],
    mut display: Option<&mut crate::attach::Host>,
) -> Result<Option<String>, String> {
    if !fits(devices[0].terminal_size()) {
        return Err(
            "Enlarge the terminal to at least 72 columns × 12 rows for both highways.".into(),
        );
    }
    let mut chart = crate::chart::load_chart(dir)?;
    chart.timing.offset += f64::from(crate::calibrate::offset_ms()?) / 1000.;
    let audio = SongAudio::for_library(dir, stream)?;
    let mode = crate::settings::mode()?;
    let theme = crate::settings::theme()?;
    let rate = scroll_rate()?;
    let color = crate::color_enabled();
    let load = |choice: Selection, device: String| {
        let track = chart
            .tracks
            .get(&choice.part)
            .and_then(|levels| levels.get(choice.level))
            .filter(|t| !t.is_empty())
            .ok_or("Selected track is no longer available")?;
        let (tempo, notes) = timeline(&chart.timing, track);
        let game = Game::new(mode, tempo);
        Ok::<_, String>(Player {
            device,
            choice,
            notes,
            game,
        })
    };
    let [p1, p2] = names;
    let mut players = [load(choices[0], p1)?, load(choices[1], p2)?];
    let mut start = 0.;
    let mut layout = None;
    let mut scratch = BoardBuf::default();
    let player_parts = [choices[0].part, choices[1].part];
    let mut last_misses = [0u64; 2];
    let mut last_wrong = [0u64; 2];
    let mut was_remote_play = false;
    loop {
        let stop = playback(&audio, &player_parts, start, None, 1.0, |tick| match tick {
            PlaybackTick::Waiting => {
                if let Some(d) = display.as_deref_mut()
                    && d.poll_inputs().into_iter().any(|ev| ev.pause)
                {
                    return Ok(Some(Stop::Paused(start)));
                }
                for input in &mut *devices {
                    let batch = input.events(false, |_, _, _, _| {})?;
                    if input.quit {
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
                let remote_events = display
                    .as_deref_mut()
                    .map_or_else(Vec::new, crate::attach::Host::poll_inputs);
                let remote_play = display
                    .as_deref()
                    .is_some_and(crate::attach::Host::remote_play_active);
                if was_remote_play && !remote_play {
                    // Attached P2 disconnected: release held remote frets and hand P2 back cleanly without resetting score.
                    players[1].game.sync_frets(now, devices[1].held());
                    mixer.set_whammy(1, 0);
                }
                was_remote_play = remote_play;

                let mut pause = false;
                let mut p2_whammy = devices[1].whammy();
                let mut p2_held = devices[1].held();
                for (idx, (p, input)) in players.iter_mut().zip(&mut *devices).enumerate() {
                    let active_whammy = if idx == 1 && remote_play {
                        let batch = input.events(false, |_, _, _, _| {})?;
                        if input.quit {
                            return Ok(Some(Stop::Quit));
                        }
                        pause |= batch.pause_pressed;
                        for ev in &remote_events {
                            if now >= start {
                                p.game.input(&p.notes, now, ev.held, ev.strum);
                            }
                            if ev.power {
                                p.game.activate(now);
                            }
                            pause |= ev.pause;
                        }
                        p.game.advance(&p.notes, now);
                        let rw = display
                            .as_deref()
                            .map_or(0, crate::attach::Host::remote_whammy);
                        p.game.whammy(&p.notes, now, rw);
                        p2_held = display
                            .as_deref()
                            .map_or(FretMask::EMPTY, crate::attach::Host::remote_held);
                        p2_whammy = (rw > 0).then_some(rw);
                        rw
                    } else {
                        pause |= p.step(input, clock, now, start)?;
                        if input.quit {
                            return Ok(Some(Stop::Quit));
                        }
                        input.whammy().unwrap_or(0)
                    };
                    mixer.set_muted(idx, p.game.stem_muted);
                    mixer.set_whammy(
                        idx,
                        if p.game.is_holding_any() {
                            active_whammy
                        } else {
                            0
                        },
                    );
                    let m = p.game.miss_events();
                    let w = p.game.wrong_strum_events();
                    if mixer.has_isolated_stem(idx) {
                        if w > last_wrong[idx] {
                            mixer.trigger_clunk();
                        }
                    } else if m > last_misses[idx] {
                        mixer.trigger_clunk();
                    }
                    last_misses[idx] = m;
                    last_wrong[idx] = w;
                }
                let size = devices[0].terminal_size();
                if !fits(size) || pause {
                    return Ok(Some(Stop::Paused(now.max(start))));
                }
                let frame = CouchFrame {
                    players: &players,
                    controls: [
                        (devices[0].held(), devices[0].whammy()),
                        (p2_held, p2_whammy),
                    ],
                    now,
                    rate,
                    color,
                    theme,
                    kind,
                    remote_play,
                };
                let attached = display.as_mut().is_some_and(|d| {
                    d.tick(|size, bytes| frame.draw(bytes, &mut scratch, size, Some(1)))
                });
                if layout != Some((size, attached)) {
                    out.write_all(b"\x1b[2J")?;
                    layout = Some((size, attached));
                }
                frame.draw(out, &mut scratch, size, attached.then_some(0))?;
                Ok(None)
            }
        })?;
        match stop {
            Stop::Quit | Stop::Failed => return Ok(None),
            Stop::Paused(at) => {
                let (tw, th) = devices[0].terminal_size();
                draw_couch_pause_card(kind, at, (tw, th), color);
                if !confirm(
                    devices,
                    true,
                    display.as_deref_mut(),
                    b"\x1b[2J\x1b[HCOUCH CO-OP / PAUSED - resume on the host",
                )? {
                    return Ok(None);
                }
                if !crate::session::countdown_devices(devices, display.as_deref_mut())? {
                    return Ok(None);
                }
                for (idx, (p, d)) in players.iter_mut().zip(&mut *devices).enumerate() {
                    d.clear_keys();
                    let held = if idx == 1
                        && display
                            .as_deref()
                            .is_some_and(crate::attach::Host::remote_play_active)
                    {
                        display
                            .as_deref()
                            .map_or(FretMask::EMPTY, crate::attach::Host::remote_held)
                    } else {
                        d.held()
                    };
                    p.game.sync_frets(at, held);
                }
                start = at;
            }
            Stop::Finished => break,
        }
    }
    for p in &mut players {
        p.game.advance(&p.notes, f64::INFINITY);
    }
    let total = band(&players);
    let p1s = players[0].game.score;
    let p2s = players[1].game.score;
    let (banner, summary) = match kind {
        CouchKind::Coop => (
            format!(
                "COUCH CO-OP / RESULTS   Band score: {}",
                crate::results::format_commas(total)
            ),
            format!("Band score: {}", crate::results::format_commas(total)),
        ),
        CouchKind::Battle => {
            let verdict = if p1s > p2s {
                format!(
                    "★ P1 WINS BY {} PTS! ★",
                    crate::results::format_commas(p1s - p2s)
                )
            } else if p2s > p1s {
                format!(
                    "★ P2 WINS BY {} PTS! ★",
                    crate::results::format_commas(p2s - p1s)
                )
            } else {
                "★ DEAD HEAT — TIE! ★".into()
            };
            let short = if p1s > p2s {
                format!(
                    "Battle: P1 wins (+{})",
                    crate::results::format_commas(p1s - p2s)
                )
            } else if p2s > p1s {
                format!(
                    "Battle: P2 wins (+{})",
                    crate::results::format_commas(p2s - p1s)
                )
            } else {
                format!("Battle: Tie ({})", crate::results::format_commas(p1s))
            };
            (format!("COUCH BATTLE / RESULTS   {verdict}"), short)
        }
    };
    let (tw, th) = devices[0].terminal_size();
    draw_couch_results_card(&banner, &players, kind, (tw, th), color);
    let result = format!(
        "\x1b[2J\x1b[H{banner}\nP2: {} pts",
        crate::results::format_commas(p2s)
    );
    confirm(devices, false, display, result.as_bytes())?;
    Ok(Some(summary))
}

fn pad_center(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        return text.chars().take(width).collect();
    }
    let left = (width - len) / 2;
    let right = width - len - left;
    format!("{}{text}{}", " ".repeat(left), " ".repeat(right))
}

fn pad_left(text: &str, width: usize) -> String {
    let len = text.chars().count();
    if len >= width {
        return text.chars().take(width).collect();
    }
    format!("{text}{}", " ".repeat(width - len))
}

fn draw_couch_pause_card(kind: CouchKind, at: f64, (tw, th): (u16, u16), color: bool) {
    let inner = 54usize;
    let w = usize::from(tw.max(60));
    let h = usize::from(th.max(12));
    let left_pad = w.saturating_sub(inner + 2) / 2;
    let top_pad = h.saturating_sub(8) / 2;
    let (bdr, hi, dim, rst) = if color {
        ("\x1b[96m", "\x1b[1;97m", "\x1b[90m", "\x1b[0m")
    } else {
        ("", "", "", "")
    };
    let heading = match kind {
        CouchKind::Coop => format!("COUCH CO-OP · PAUSED ({at:.2}s)"),
        CouchKind::Battle => format!("⚔ 1v1 BATTLE · PAUSED ({at:.2}s)"),
    };
    let mut out = String::from("\x1b[2J\x1b[H");
    for _ in 0..top_pad {
        out.push('\n');
    }
    let m = " ".repeat(left_pad);
    let _ = writeln!(out, "{m}{bdr}╭{}╮{rst}", "─".repeat(inner));
    let _ = writeln!(
        out,
        "{m}{bdr}│{rst}{hi}{}{rst}{bdr}│{rst}",
        pad_center(&heading, inner)
    );
    let _ = writeln!(out, "{m}{bdr}├{}┤{rst}", "─".repeat(inner));
    let _ = writeln!(
        out,
        "{m}{bdr}│{rst}{}{bdr}│{rst}",
        pad_center("Enter / Green : Resume", inner)
    );
    let _ = writeln!(
        out,
        "{m}{bdr}│{rst}{}{bdr}│{rst}",
        pad_center("Esc   / Red   : Return to Library", inner)
    );
    let _ = writeln!(
        out,
        "{m}{bdr}│{rst}{dim}{}{rst}{bdr}│{rst}",
        pad_center("Both highways need >= 72×12 terminal", inner)
    );
    let _ = writeln!(out, "{m}{bdr}╰{}╯{rst}", "─".repeat(inner));
    print!("{out}");
}

fn draw_couch_results_card(
    banner: &str,
    players: &[Player; 2],
    kind: CouchKind,
    (tw, th): (u16, u16),
    color: bool,
) {
    let inner = 62usize;
    let w = usize::from(tw.max(66));
    let h = usize::from(th.max(16));
    let left_pad = w.saturating_sub(inner + 2) / 2;
    let top_pad = h.saturating_sub(14) / 2;
    let (bdr, gold, p1c, p2c, dim, rst) = if color {
        (
            "\x1b[96m",
            "\x1b[1;93m",
            "\x1b[1;96m",
            "\x1b[1;95m",
            "\x1b[90m",
            "\x1b[0m",
        )
    } else {
        ("", "", "", "", "", "")
    };
    let mut out = String::from("\x1b[2J\x1b[H");
    for _ in 0..top_pad {
        out.push('\n');
    }
    let m = " ".repeat(left_pad);
    let _ = writeln!(out, "{m}{bdr}╭{}╮{rst}", "─".repeat(inner));
    let _ = writeln!(
        out,
        "{m}{bdr}│{rst}{gold}{}{rst}{bdr}│{rst}",
        pad_center(banner, inner)
    );
    let _ = writeln!(out, "{m}{bdr}├{}┤{rst}", "─".repeat(inner));
    for (i, p) in players.iter().enumerate() {
        let g = &p.game;
        let pc = if i == 0 { p1c } else { p2c };
        let header = format!("  P{} · {} · {}", i + 1, p.device, p.choice);
        let stats = format!(
            "    {} pts   ·   {}/{} hits   ·   Best combo {}",
            crate::results::format_commas(g.score),
            g.hits,
            g.hits + g.misses,
            g.best_combo
        );
        let _ = writeln!(
            out,
            "{m}{bdr}│{rst}{pc}{}{rst}{bdr}│{rst}",
            pad_left(&header, inner)
        );
        let _ = writeln!(out, "{m}{bdr}│{rst}{}{bdr}│{rst}", pad_left(&stats, inner));
        if i == 0 {
            let _ = writeln!(
                out,
                "{m}{bdr}│{rst}{dim}{}{rst}{bdr}│{rst}",
                " ".repeat(inner)
            );
        }
    }
    let _ = writeln!(out, "{m}{bdr}├{}┤{rst}", "─".repeat(inner));
    let footer = match kind {
        CouchKind::Coop => "Enter/Green or Esc/Red: Library · Band mode (no solo PB)",
        CouchKind::Battle => "Enter/Green or Esc/Red: Library · Battle mode (no solo PB)",
    };
    let _ = writeln!(
        out,
        "{m}{bdr}│{rst}{dim}{}{rst}{bdr}│{rst}",
        pad_center(footer, inner)
    );
    let _ = writeln!(out, "{m}{bdr}╰{}╯{rst}", "─".repeat(inner));
    print!("{out}");
}

fn confirm(
    devices: &mut [Inputs; 2],
    resume: bool,
    mut display: Option<&mut crate::attach::Host>,
    message: &[u8],
) -> Result<bool, String> {
    io::stdout().flush().map_err(|e| e.to_string())?;
    loop {
        if let Some(d) = &mut display {
            d.message(message);
        }
        for d in &mut *devices {
            let mut choose = None;
            let batch = d
                .events(true, |_, before, held, _| {
                    let press = held.rising_edges(before);
                    if press.contains(FretMask::RED) {
                        choose = Some(false);
                    } else if press.contains(FretMask::GREEN) {
                        choose = Some(true);
                    }
                })
                .map_err(|e| e.to_string())?;
            if d.quit || batch.keys.contains(&KeyCode::Esc) || choose == Some(false) {
                return Ok(false);
            }
            if (batch.keys.contains(&KeyCode::Enter) || choose == Some(true))
                && (!resume || fits(d.terminal_size()))
            {
                return Ok(true);
            }
        }
        let wait = display.is_some().then_some(Duration::from_millis(80));
        wait_slice(devices, wait);
    }
}

fn write_truncated(out: &mut impl Write, text: &str, max_chars: usize) -> io::Result<()> {
    for ch in text.chars().take(max_chars) {
        let mut buf = [0u8; 4];
        out.write_all(ch.encode_utf8(&mut buf).as_bytes())?;
    }
    Ok(())
}

struct CouchFrame<'a> {
    players: &'a [Player; 2],
    controls: [(FretMask, Option<u8>); 2],
    now: f64,
    rate: u8,
    color: bool,
    theme: Theme,
    kind: CouchKind,
    remote_play: bool,
}

impl CouchFrame<'_> {
    fn draw(
        &self,
        out: &mut impl Write,
        buf: &mut BoardBuf,
        (w, h): (u16, u16),
        only: Option<usize>,
    ) -> io::Result<()> {
        let Self {
            players,
            controls,
            now,
            rate,
            color,
            theme,
            kind,
            remote_play,
        } = *self;
        if color && matches!(kind, CouchKind::Battle) {
            write_colored_battle_header(
                out,
                players[0].game.score,
                players[1].game.score,
                now,
                usize::from(w),
            )?;
        } else {
            out.write_all(b"\x1b[H")?;
            buf.panel_line.clear();
            match kind {
                CouchKind::Coop => {
                    let _ = write!(
                        buf.panel_line,
                        "COUCH CO-OP / {}  Band: {}  {now:.2}s  P/Esc: pause",
                        players[0].game.mode.name(),
                        band(players)
                    );
                }
                CouchKind::Battle => {
                    let _ = write!(
                        buf.panel_line,
                        "BATTLE  {}  {now:.2}s  P/Esc: pause",
                        battle_bar(players[0].game.score, players[1].game.score)
                    );
                }
            }
            write_truncated(out, &buf.panel_line, usize::from(w))?;
            out.write_all(b"\x1b[K")?;
        }

        let count = usize::from(h) - 7;
        let width = usize::from(w) / if only.is_some() { 1 } else { 2 };
        let show_divider = color && only.is_none() && w >= 76;
        for (i, p) in players.iter().enumerate() {
            if only.is_some_and(|id| id != i) {
                continue;
            }
            let col = 1 + if only.is_some() { 0 } else { i * width } + (width - 36) / 2;
            let g = &p.game;
            let p_ink = if !color {
                ""
            } else if i == 0 {
                "\x1b[1;96m"
            } else {
                "\x1b[1;95m"
            };
            let reset = if color { "\x1b[0m" } else { "" };

            // Keep the full track & difficulty legible while guaranteeing no wrap past pane width.
            buf.panel_line.clear();
            let choice = p.choice.to_string();
            let overhead = 6 + choice.chars().count(); // "P1 " + " · " + choice
            let dev_budget = width.saturating_sub(overhead).min(12);
            let _ = write!(buf.panel_line, "P{} ", i + 1);
            for ch in p.device.chars().take(dev_budget) {
                buf.panel_line.push(ch);
            }
            let _ = write!(buf.panel_line, " · {choice}");
            write!(out, "\x1b[2;{col}H{p_ink}")?;
            write_truncated(out, &buf.panel_line, width)?;
            write!(out, "{reset}\x1b[K")?;

            let (held, whammy) = controls[i];
            // Reuse the solo board glyphs and hit feedback in a scratch buffer (0 allocs/frame).
            let mut rows_buf = std::mem::take(&mut buf.couch_row);
            rows_buf.clear();
            board(
                &mut rows_buf,
                buf,
                &p.notes,
                now,
                Some(PlayerHud {
                    game: g,
                    held,
                    hint: "",
                    whammy,
                    pb_delta: None,
                }),
                BoardLayout {
                    color,
                    theme,
                    rows_per_second: rate,
                    count,
                    pad: 0,
                    side: false,
                    columns: 0,
                    spectrum: None,
                },
            )?;
            for (j, row) in rows_buf.split_inclusive(|b| *b == b'\n').enumerate() {
                write!(out, "\x1b[{};{col}H", j + 3)?;
                out.write_all(row.strip_suffix(b"\n").unwrap_or(row))?;
            }
            buf.couch_row = rows_buf;

            write!(
                out,
                "\x1b[{};{col}H{p_ink}{} pts{reset} · {} combo · ×{}\x1b[K",
                count + 4,
                g.score,
                g.streak,
                g.multiplier()
            )?;
            write!(
                out,
                "\x1b[{};{col}HHits {} · Misses {}\x1b[K",
                count + 5,
                g.hits,
                g.misses
            )?;
            write!(out, "\x1b[{};{col}H", count + 6)?;
            if g.mode == Mode::Standard {
                let sp_ink = if !color {
                    ""
                } else if g.power.active() {
                    "\x1b[1;96m"
                } else if g.power.ready() {
                    "\x1b[1;93m"
                } else {
                    ""
                };
                write!(
                    out,
                    "{sp_ink}Power {}% {}{reset}",
                    g.power.percent(),
                    if g.power.active() {
                        "★ ACTIVE"
                    } else if g.power.ready() {
                        "READY"
                    } else {
                        ""
                    }
                )?;
            } else {
                write!(out, "Timing {:.1}%", g.timing_percent())?;
            }
            out.write_all(b"\x1b[K")?;
        }
        if show_divider {
            let mid = width;
            for row in 2..=(count + 6) {
                write!(out, "\x1b[{row};{mid}H\x1b[90m│\x1b[0m")?;
            }
        }
        write!(
            out,
            "\x1b[{h};1H{}\x1b[K",
            match (only, remote_play) {
                (Some(1), true) => {
                    "P2 interactive · A S D F G + Space (or guitar) · Esc: pause · Ctrl+C: detach"
                }
                (Some(1), false) => {
                    "P2 display only · Focus the host for keyboard input (or use --play)"
                }
                (Some(_), true) => "P2 playing on attached terminal · Keep P1 focus here",
                (Some(_), false) => "P2 on second monitor · Keep keyboard focus here",
                (None, _) => "Keyboard: A S D F G + Space   ·   No fail",
            }
        )?;
        out.flush()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::Instrument;

    #[test]
    fn smallest_split_draws_distinct_tracks_frets_and_scores() {
        assert!(fits(MIN_SIZE) && !fits((71, 12)) && !fits((72, 11)));
        let mut players = [Instrument::Lead, Instrument::Rhythm].map(|part| Player {
            device: if part == Instrument::Lead {
                "Keyboard"
            } else {
                "Guitar BT"
            }
            .into(),
            choice: Selection { part, level: 3 },
            notes: vec![],
            game: Game::default(),
        });
        players[0].game.score = 50;
        players[1].game.score = 100;
        let mut screen = Vec::new();
        let mut scratch = BoardBuf::default();
        let frame = CouchFrame {
            players: &players,
            controls: [(FretMask::from_raw(1), None), (FretMask::from_raw(2), None)],
            now: 1.,
            rate: 20,
            color: false,
            theme: Theme::Default,
            kind: CouchKind::Coop,
            remote_play: false,
        };
        frame
            .draw(&mut screen, &mut scratch, MIN_SIZE, None)
            .unwrap();
        let screen = String::from_utf8(screen).unwrap();
        assert!(screen.contains("Band: 150"));
        assert!(screen.contains("\x1b[2;1HP1 Keyboard · Lead Guitar · Expert"));
        // P2 header fits within 36 columns without wrapping past column 72.
        assert!(screen.contains("\x1b[2;37HP2 Guitar B · Rhythm Guitar · Expert"));
        assert!(screen.contains("==▶ (G) [_]") && screen.contains("==▶ [_] (R)"));
        assert!(screen.contains("1H50 pts") && screen.contains("37H100 pts"));
        assert!(!screen.contains('\n'));
        for i in 0..2 {
            let mut single = Vec::new();
            frame
                .draw(&mut single, &mut scratch, MIN_SIZE, Some(i))
                .unwrap();
            let single = String::from_utf8(single).unwrap();
            assert_eq!(single.contains("Lead Guitar"), i == 0);
            assert_eq!(single.contains("Rhythm Guitar"), i == 1);
            assert!(single.contains("Band: 150"));
        }

        // Battle mode draws a tug-of-war lead bar in the header.
        let battle_frame = CouchFrame {
            kind: CouchKind::Battle,
            ..frame
        };
        let mut battle_out = Vec::new();
        battle_frame
            .draw(&mut battle_out, &mut scratch, MIN_SIZE, None)
            .unwrap();
        let battle_screen = String::from_utf8(battle_out).unwrap();
        assert!(battle_screen.contains("BATTLE") && battle_screen.contains("P2 +50"));
    }
}

//! Keep a physical device in exactly one slot from claiming through playback.
//! Slots 0 and 1 are borrowed from the host and returned even on cancellation.
use super::{Guitar, Inputs, MenuRepeat, wait_slice};
use crate::instrument::{FretMask, Selection};
use crossterm::event::KeyCode;
use std::{
    fmt::Write as _,
    io::{self, Write},
    time::Duration,
};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CouchKind {
    #[default]
    Coop,
    Battle,
}

impl CouchKind {
    pub const fn toggle(self) -> Self {
        match self {
            Self::Coop => Self::Battle,
            Self::Battle => Self::Coop,
        }
    }

    pub const fn label(self) -> &'static str {
        match self {
            Self::Coop => "Co-op (Band)",
            Self::Battle => "Battle (1v1 Score Tug-of-War)",
        }
    }
}

pub struct CouchInputs {
    devices: Vec<Inputs>,
}

const REMOTE_SEAT: usize = usize::MAX;

impl CouchInputs {
    pub fn session<T>(
        host: &mut Inputs,
        run: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut pool = Self {
            devices: vec![
                Inputs {
                    keyboard: host.keyboard.take(),
                    term_size: host.term_size,
                    ..Default::default()
                },
                Inputs {
                    guitar: host.guitar.take(),
                    term_size: host.term_size,
                    ..Default::default()
                },
            ],
        };
        pool.refresh();
        let result = run(&mut pool);
        host.quit |= pool.devices.iter().any(|d| d.quit);
        host.term_size = pool.devices[0].term_size;
        host.keyboard = pool.devices[0].keyboard.take();
        host.guitar = pool.devices[1]
            .guitar
            .take()
            .or_else(|| pool.devices.iter_mut().find_map(|d| d.guitar.take()));
        host.clear_keys();
        host.repeat = MenuRepeat::default();
        result
    }

    fn refresh(&mut self) {
        if std::env::var_os("FRETLINE_KEYBOARD_ONLY").as_deref() == Some(std::ffi::OsStr::new("1"))
        {
            return;
        }
        let existing = self
            .devices
            .iter()
            .filter_map(|d| d.guitar.as_ref())
            .collect::<Vec<_>>();
        let new = Guitar::additional(&existing);
        self.devices.extend(new.into_iter().map(|g| Inputs {
            guitar: Some(g),
            ..Default::default()
        }));
    }

    fn name(&self, id: usize) -> Option<&str> {
        if id == REMOTE_SEAT {
            return Some("Attached P2");
        }
        let d = &self.devices[id];
        if d.keyboard.is_some() {
            Some("Keyboard")
        } else {
            d.guitar.as_ref().map(Guitar::name)
        }
    }

    pub fn setup(
        &mut self,
        tracks: &[Selection],
        mut display: Option<&mut crate::attach::Host>,
    ) -> Result<Option<Setup>, String> {
        let mut seats = Vec::new();
        let mut picks = Vec::new();
        let mut cursor: usize = 0;
        let mut kind = CouchKind::Coop;
        let mut redraw = true;
        let mut notice = "";
        let mut buf = String::with_capacity(1024);
        let mut last_remote = false;
        let mut remote_prev_held = FretMask::EMPTY;
        loop {
            let mut remote_events = Vec::new();
            let mut remote_connected = false;
            if let Some(d) = &mut display {
                d.waiting();
                remote_events = d.poll_inputs();
                remote_connected = d.remote_play_active();
            }
            if remote_connected != last_remote {
                last_remote = remote_connected;
                redraw = true;
            }
            let claiming = seats.len() < 2;
            if redraw {
                buf.clear();
                let _ = writeln!(
                    buf,
                    "\x1b[HCOUCH MODE: {}   ·   B: switch mode   ·   Optional P2: fretline attach --player 2 [--play]\x1b[K\n\x1b[K",
                    kind.label()
                );
                for (p, &id) in seats.iter().enumerate() {
                    let _ = writeln!(
                        buf,
                        "P{}: {}\x1b[K",
                        p + 1,
                        self.name(id).unwrap_or("disconnected")
                    );
                }
                if claiming {
                    let _ = writeln!(
                        buf,
                        "P{}: claim your device\x1b[K\nStrum your guitar or press Space for the keyboard.\x1b[K",
                        seats.len() + 1
                    );
                    for i in 0..self.devices.len() {
                        if let Some(name) = self.name(i) {
                            let _ = writeln!(
                                buf,
                                "  {}{}\x1b[K",
                                name,
                                if seats.contains(&i) { " (claimed)" } else { "" }
                            );
                        }
                    }
                    if remote_connected {
                        let _ = writeln!(
                            buf,
                            "  Attached P2 (--play){}\x1b[K",
                            if seats.contains(&REMOTE_SEAT) {
                                " (claimed)"
                            } else {
                                ""
                            }
                        );
                    }
                    let _ = writeln!(
                        buf,
                        "B: toggle Co-op/Battle   F5: refresh mapped guitars   Esc/red: back\x1b[K\n{notice}\x1b[K"
                    );
                } else {
                    let _ = writeln!(
                        buf,
                        "P{} · {} · Choose track\x1b[K",
                        picks.len() + 1,
                        self.name(seats[picks.len()]).unwrap_or("disconnected")
                    );
                    let (_, term_h) = self.devices[0].terminal_size();
                    let height = usize::from(if term_h > 0 { term_h } else { 24 })
                        .saturating_sub(9)
                        .max(1);
                    let start = cursor
                        .saturating_sub(height / 2)
                        .min(tracks.len().saturating_sub(height));
                    for (i, t) in tracks.iter().enumerate().skip(start).take(height) {
                        let _ = writeln!(buf, "{} {t}\x1b[K", if i == cursor { "▶" } else { " " });
                    }
                    let _ = writeln!(
                        buf,
                        "↑↓/strum: move   Enter/green: select   Esc/red: back\x1b[K"
                    );
                }
                buf.push_str("\x1b[J");
                let mut out = io::stdout().lock();
                out.write_all(buf.as_bytes()).map_err(|e| e.to_string())?;
                out.flush().map_err(|e| e.to_string())?;
                redraw = false;
            }
            let active_seat = (!claiming).then(|| seats[picks.len()]);
            let mut action = None;
            for ev in &remote_events {
                let press = ev.held.rising_edges(remote_prev_held);
                remote_prev_held = ev.held;
                if claiming && seats.len() == 1 && remote_connected && ev.strum {
                    action = Some((REMOTE_SEAT, KeyCode::Char(' ')));
                } else if !claiming && active_seat == Some(REMOTE_SEAT) {
                    if ev.strum {
                        action = Some((REMOTE_SEAT, KeyCode::Down));
                    } else if press.contains(FretMask::GREEN) {
                        action = Some((REMOTE_SEAT, KeyCode::Enter));
                    } else if press.contains(FretMask::RED) || ev.pause {
                        action = Some((REMOTE_SEAT, KeyCode::Esc));
                    }
                }
            }
            for (id, d) in self.devices.iter_mut().enumerate() {
                if d.guitar.is_none() && d.keyboard.is_none() {
                    continue;
                }
                if claiming {
                    d.repeat = MenuRepeat::default();
                }
                let can_pick = claiming
                    || active_seat == Some(id)
                    || (active_seat == Some(REMOTE_SEAT) && id == 0);
                let batch = d.events(true, |_, before, held, dir| {
                    let press = held.rising_edges(before);
                    if let Some(down) = dir {
                        if can_pick {
                            action = Some((
                                id,
                                if claiming {
                                    KeyCode::Char(' ')
                                } else if down {
                                    KeyCode::Down
                                } else {
                                    KeyCode::Up
                                },
                            ));
                        }
                    } else if press.contains(FretMask::RED) {
                        action = Some((id, KeyCode::Esc));
                    } else if press.contains(FretMask::GREEN) && !claiming && can_pick {
                        action = Some((id, KeyCode::Enter));
                    }
                });
                if d.quit {
                    return Ok(None);
                }
                match batch {
                    Ok(batch) => {
                        if batch.resized {
                            redraw = true;
                        }
                        for k in batch.keys {
                            // Always allow keyboard Esc/Backspace/F5; restrict track selection
                            // arrows/Enter to the active seat (or keyboard if it is the only admin).
                            if can_pick || matches!(k, KeyCode::Esc | KeyCode::Backspace) {
                                action = Some((id, k));
                            }
                        }
                    }
                    Err(_) if d.guitar.is_some() => {
                        d.guitar = None;
                        seats.clear();
                        picks.clear();
                        cursor = 0;
                        notice = "Guitar disconnected. Claim again, or reconnect and press F5.";
                        action = None;
                        redraw = true;
                        break;
                    }
                    Err(e) => return Err(e.to_string()),
                }
            }
            match action {
                Some((_, KeyCode::Char('b' | 'B'))) => {
                    kind = kind.toggle();
                    notice = "";
                    redraw = true;
                }
                Some((_, KeyCode::F(5))) if claiming => {
                    self.refresh();
                    redraw = true;
                }
                Some((_, KeyCode::Esc | KeyCode::Backspace)) => {
                    if let Some(i) = picks.pop() {
                        cursor = i;
                    } else if seats.pop().is_none() {
                        return Ok(None);
                    }
                    notice = "";
                    redraw = true;
                }
                Some((id, KeyCode::Char(' '))) if claiming => {
                    notice = if seats.contains(&id) {
                        "Already claimed. Use a different device."
                    } else {
                        seats.push(id);
                        ""
                    };
                    redraw = true;
                }
                Some((_, key @ (KeyCode::Up | KeyCode::Down))) if !claiming => {
                    cursor = (cursor
                        + if key == KeyCode::Down {
                            1
                        } else {
                            tracks.len() - 1
                        })
                        % tracks.len();
                    redraw = true;
                }
                Some((_, KeyCode::Enter)) if !claiming => {
                    picks.push(cursor);
                    if picks.len() == 2 {
                        return Ok(Some(Setup {
                            ids: [seats[0], seats[1]],
                            tracks: [tracks[picks[0]], tracks[picks[1]]],
                            kind,
                        }));
                    }
                    redraw = true;
                }
                _ => {
                    if !redraw {
                        // Wake periodically only if a P2 display socket might accept a new peer.
                        let wait = display.is_some().then_some(Duration::from_millis(80));
                        wait_slice(&self.devices, wait);
                    }
                }
            }
        }
    }

    pub fn play<T>(
        &mut self,
        setup: Setup,
        play: impl FnOnce(&mut [Inputs; 2], [String; 2]) -> Result<T, String>,
    ) -> Result<T, String> {
        let names = setup.ids.map(|id| self.name(id).unwrap().to_owned());
        let term_size = self.devices[0].term_size;
        let mut players = setup.ids.map(|id| {
            if id == REMOTE_SEAT {
                Inputs::default()
            } else {
                std::mem::take(&mut self.devices[id])
            }
        });
        for p in &mut players {
            p.term_size = term_size;
        }
        if !setup.ids.contains(&0) {
            players[0].keyboard = self.devices[0].keyboard.take();
            players[0].admin_keys = true;
        }
        let result = play(&mut players, names);
        if players[0].admin_keys {
            self.devices[0].keyboard = players[0].keyboard.take();
            self.devices[0].term_size = players[0].term_size;
            players[0].admin_keys = false;
        }
        for (id, d) in setup.ids.into_iter().zip(players) {
            if id != REMOTE_SEAT {
                self.devices[id] = d;
            }
        }
        result
    }
}

pub struct Setup {
    ids: [usize; 2],
    pub tracks: [Selection; 2],
    pub kind: CouchKind,
}

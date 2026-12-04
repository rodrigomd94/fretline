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
                let (term_w, term_h) = self.devices[0].terminal_size();
                let color = crate::color_enabled();
                self.render_setup_lobby(
                    &mut buf,
                    kind,
                    &seats,
                    &picks,
                    tracks,
                    cursor,
                    remote_connected,
                    notice,
                    (term_w, term_h),
                    color,
                );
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

    #[allow(clippy::too_many_arguments)]
    fn render_setup_lobby(
        &self,
        buf: &mut String,
        kind: CouchKind,
        seats: &[usize],
        picks: &[usize],
        tracks: &[Selection],
        cursor: usize,
        remote_connected: bool,
        notice: &str,
        (term_w, term_h): (u16, u16),
        color: bool,
    ) {
        let w = usize::from(if term_w > 0 { term_w } else { 80 });
        let h = usize::from(if term_h > 0 { term_h } else { 24 });
        let inner = w.saturating_sub(4).clamp(48, 68);
        let left_pad = w.saturating_sub(inner + 2) / 2;
        let m = " ".repeat(left_pad);

        let (bdr, bdr_dim, white, cyan, mag, yellow, green, dim, rst) = if color {
            (
                if matches!(kind, CouchKind::Battle) {
                    "\x1b[95m"
                } else {
                    "\x1b[96m"
                },
                "\x1b[90m",
                "\x1b[1;97m",
                "\x1b[1;96m",
                "\x1b[1;95m",
                "\x1b[1;93m",
                "\x1b[1;92m",
                "\x1b[90m",
                "\x1b[0m",
            )
        } else {
            ("", "", "", "", "", "", "", "", "")
        };

        let claiming = seats.len() < 2;
        let half = (inner.saturating_sub(3)) / 2;
        let right_half = inner.saturating_sub(3 + half);

        let pad_l = |s: &str, width: usize| -> String {
            let n = s.chars().count();
            if n >= width {
                s.chars().take(width).collect()
            } else {
                format!("{s}{}", " ".repeat(width - n))
            }
        };
        let pad_c = |s: &str, width: usize| -> String {
            let n = s.chars().count();
            if n >= width {
                s.chars().take(width).collect()
            } else {
                let l = (width - n) / 2;
                let r = width - n - l;
                format!("{}{s}{}", " ".repeat(l), " ".repeat(r))
            }
        };

        // Estimate rendered height so we can vertically center cleanly on tall terminals.
        let body_rows = if claiming {
            let devs = (0..self.devices.len())
                .filter(|&i| self.name(i).is_some())
                .count()
                + usize::from(remote_connected);
            4 + devs.max(1)
        } else {
            let avail = h.saturating_sub(14).clamp(4, 10);
            2 + tracks.len().min(avail)
        };
        let total_rows = 10 + body_rows;
        let top_pad = h.saturating_sub(total_rows) / 2;

        buf.clear();
        buf.push_str("\x1b[H");
        for _ in 0..top_pad {
            buf.push_str("\x1b[K\n");
        }

        // Top border
        let _ = writeln!(buf, "{m}{bdr}╭{}╮{rst}\x1b[K", "─".repeat(inner));

        // Mode selector pill bar: [ CO-OP · BAND ]   [ ⚔ 1v1 BATTLE ]
        let coop_pill = if matches!(kind, CouchKind::Coop) {
            "▸ [ CO-OP · BAND ]"
        } else {
            "  [ CO-OP · BAND ]"
        };
        let battle_pill = if matches!(kind, CouchKind::Battle) {
            "▸ [ ⚔ 1v1 BATTLE ]"
        } else {
            "  [ ⚔ 1v1 BATTLE ]"
        };
        let pill_plain_len = coop_pill.chars().count() + 4 + battle_pill.chars().count();
        let pill_l = inner.saturating_sub(pill_plain_len) / 2;
        let pill_r = inner.saturating_sub(pill_plain_len + pill_l);
        let coop_ink = if matches!(kind, CouchKind::Coop) {
            cyan
        } else {
            dim
        };
        let battle_ink = if matches!(kind, CouchKind::Battle) {
            mag
        } else {
            dim
        };
        let _ = writeln!(
            buf,
            "{m}{bdr}│{rst}{}{coop_ink}{coop_pill}{rst}    {battle_ink}{battle_pill}{rst}{}{bdr}│{rst}\x1b[K",
            " ".repeat(pill_l),
            " ".repeat(pill_r)
        );
        let _ = writeln!(
            buf,
            "{m}{bdr}│{rst}{dim}{}{rst}{bdr}│{rst}\x1b[K",
            pad_c(
                "Press [B] to switch between Co-op and 1v1 Score Battle",
                inner
            )
        );
        let _ = writeln!(buf, "{m}{bdr}├{}┤{rst}\x1b[K", "─".repeat(inner));

        // Side-by-side P1 (cyan) & P2 (magenta) seat cards
        let seat_line = |idx: usize| -> (String, String, bool) {
            let dev = seats
                .get(idx)
                .and_then(|&id| self.name(id))
                .map(|n| format!("✓ {n}"))
                .unwrap_or_else(|| {
                    if claiming && seats.len() == idx {
                        "▸ Claiming device…".into()
                    } else {
                        "  Waiting…".into()
                    }
                });
            let trk = picks
                .get(idx)
                .and_then(|&t| tracks.get(t))
                .map(|t| format!("♪ {t}"))
                .unwrap_or_else(|| {
                    if !claiming && picks.len() == idx {
                        "▸ Picking track…".into()
                    } else if seats.len() > idx {
                        "  Ready".into()
                    } else {
                        String::new()
                    }
                });
            let active = (claiming && seats.len() == idx) || (!claiming && picks.len() == idx);
            (dev, trk, active)
        };
        let (p1_dev, p1_trk, p1_act) = seat_line(0);
        let (p2_dev, p2_trk, p2_act) = seat_line(1);
        let p1_hdr = if p1_act {
            " ● PLAYER 1"
        } else {
            "   PLAYER 1"
        };
        let p2_hdr = if p2_act {
            " ● PLAYER 2"
        } else {
            "   PLAYER 2"
        };
        let _ = writeln!(
            buf,
            "{m}{bdr}│{rst} {cyan}{}{rst}{bdr_dim}│{rst}{mag}{}{rst} {bdr}│{rst}\x1b[K",
            pad_l(p1_hdr, half),
            pad_l(p2_hdr, right_half)
        );
        let _ = writeln!(
            buf,
            "{m}{bdr}│{rst} {white}{}{rst}{bdr_dim}│{rst}{white}{}{rst} {bdr}│{rst}\x1b[K",
            pad_l(&format!("   {p1_dev}"), half),
            pad_l(&format!("   {p2_dev}"), right_half)
        );
        let _ = writeln!(
            buf,
            "{m}{bdr}│{rst} {dim}{}{rst}{bdr_dim}│{rst}{dim}{}{rst} {bdr}│{rst}\x1b[K",
            pad_l(&format!("   {p1_trk}"), half),
            pad_l(&format!("   {p2_trk}"), right_half)
        );
        let _ = writeln!(buf, "{m}{bdr}├{}┤{rst}\x1b[K", "─".repeat(inner));

        // Interactive body: Device claiming OR Track selection
        if claiming {
            let who = seats.len() + 1;
            let p_ink = if who == 1 { cyan } else { mag };
            let _ = writeln!(
                buf,
                "{m}{bdr}│{rst} {p_ink}{}{rst} {bdr}│{rst}\x1b[K",
                pad_l(
                    &format!("P{who}: Claim your controller  (Strum guitar or press Space)"),
                    inner - 2
                )
            );
            let _ = writeln!(buf, "{m}{bdr}│{rst}{}{bdr}│{rst}\x1b[K", " ".repeat(inner));
            for i in 0..self.devices.len() {
                if let Some(name) = self.name(i) {
                    let claimed = seats.contains(&i);
                    let row_ink = if claimed { green } else { white };
                    let tag = if claimed { "✓ claimed" } else { "● ready" };
                    let line = format!("  {name}   [{tag}]");
                    let _ = writeln!(
                        buf,
                        "{m}{bdr}│{rst} {row_ink}{}{rst} {bdr}│{rst}\x1b[K",
                        pad_l(&line, inner - 2)
                    );
                }
            }
            if remote_connected {
                let claimed = seats.contains(&REMOTE_SEAT);
                let row_ink = if claimed { green } else { mag };
                let tag = if claimed {
                    "✓ claimed"
                } else {
                    "● connected"
                };
                let line = format!("  Attached P2 (--play)   [{tag}]");
                let _ = writeln!(
                    buf,
                    "{m}{bdr}│{rst} {row_ink}{}{rst} {bdr}│{rst}\x1b[K",
                    pad_l(&line, inner - 2)
                );
            }
            let _ = writeln!(buf, "{m}{bdr}│{rst}{}{bdr}│{rst}\x1b[K", " ".repeat(inner));
            let tip = if !notice.is_empty() {
                notice
            } else {
                "Optional 2nd screen: fretline attach --player 2 --play"
            };
            let tip_ink = if !notice.is_empty() { yellow } else { dim };
            let _ = writeln!(
                buf,
                "{m}{bdr}│{rst} {tip_ink}{}{rst} {bdr}│{rst}\x1b[K",
                pad_l(tip, inner - 2)
            );
        } else {
            let who = picks.len() + 1;
            let p_ink = if who == 1 { cyan } else { mag };
            let row_bg = if !color {
                ""
            } else if who == 1 {
                "\x1b[48;2;20;44;62m\x1b[1;97m"
            } else {
                "\x1b[48;2;54;24;58m\x1b[1;97m"
            };
            let dev = self.name(seats[picks.len()]).unwrap_or("disconnected");
            let _ = writeln!(
                buf,
                "{m}{bdr}│{rst} {p_ink}{}{rst} {bdr}│{rst}\x1b[K",
                pad_l(
                    &format!("P{who} · {dev} — Choose track & difficulty"),
                    inner - 2
                )
            );
            let _ = writeln!(buf, "{m}{bdr}│{rst}{}{bdr}│{rst}\x1b[K", " ".repeat(inner));
            let height = h.saturating_sub(14).clamp(4, 10);
            let start = cursor
                .saturating_sub(height / 2)
                .min(tracks.len().saturating_sub(height));
            for (i, t) in tracks.iter().enumerate().skip(start).take(height) {
                let selected = i == cursor;
                let line = format!(" {} {t}", if selected { "▸" } else { " " });
                let ink = if selected { row_bg } else { "" };
                let _ = writeln!(
                    buf,
                    "{m}{bdr}│{rst} {ink}{}{rst} {bdr}│{rst}\x1b[K",
                    pad_l(&line, inner - 2)
                );
            }
        }

        // Footer keybind bar
        let _ = writeln!(buf, "{m}{bdr}├{}┤{rst}\x1b[K", "─".repeat(inner));
        let keys = if claiming {
            "[B] Mode   [Space/Strum] Claim   [F5] Refresh   [Esc/Red] Back"
        } else {
            "[↑↓/Strum] Move   [Enter/Green] Select   [B] Mode   [Esc/Red] Back"
        };
        let _ = writeln!(
            buf,
            "{m}{bdr}│{rst}{dim}{}{rst}{bdr}│{rst}\x1b[K",
            pad_c(keys, inner)
        );
        let _ = writeln!(buf, "{m}{bdr}╰{}╯{rst}\x1b[K", "─".repeat(inner));
        buf.push_str("\x1b[J");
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

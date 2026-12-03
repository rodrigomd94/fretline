//! Keep a physical device in exactly one slot from claiming through playback.
//! Slots 0 and 1 are borrowed from the host and returned even on cancellation.
use super::{Guitar, Inputs, MenuRepeat};
use crate::instrument::Selection;
use crossterm::event::KeyCode;
use std::{
    io::{self, Write},
    time::Duration,
};

pub struct CouchInputs {
    devices: Vec<Inputs>,
}

impl CouchInputs {
    pub fn session<T>(
        host: &mut Inputs,
        run: impl FnOnce(&mut Self) -> Result<T, String>,
    ) -> Result<T, String> {
        let mut pool = Self {
            devices: vec![
                Inputs {
                    keyboard: host.keyboard.take(),
                    ..Default::default()
                },
                Inputs {
                    guitar: host.guitar.take(),
                    ..Default::default()
                },
            ],
        };
        pool.refresh();
        let result = run(&mut pool);
        host.quit |= pool.devices.iter().any(|d| d.quit);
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
        let mut redraw = true;
        let mut notice = "";
        loop {
            if let Some(d) = &mut display {
                d.waiting();
            }
            let claiming = seats.len() < 2;
            if redraw {
                print!(
                    "\x1b[2J\x1b[HCOUCH CO-OP   ·   Optional display: fretline attach --player 2\n\n"
                );
                for (p, &id) in seats.iter().enumerate() {
                    println!("P{}: {}", p + 1, self.name(id).unwrap_or("disconnected"));
                }
                if claiming {
                    println!(
                        "P{}: claim your device\nStrum your guitar or press Space for the keyboard.",
                        seats.len() + 1
                    );
                    for i in 0..self.devices.len() {
                        if let Some(name) = self.name(i) {
                            println!(
                                "  {name}{}",
                                if seats.contains(&i) { " (claimed)" } else { "" }
                            );
                        }
                    }
                    println!("F5: refresh mapped guitars   Esc/red: back\n{notice}");
                } else {
                    println!(
                        "P{} · {} · Choose track",
                        picks.len() + 1,
                        self.name(seats[picks.len()]).unwrap_or("disconnected")
                    );
                    let height = usize::from(crossterm::terminal::size().unwrap_or((80, 24)).1)
                        .saturating_sub(9)
                        .max(1);
                    let start = cursor
                        .saturating_sub(height / 2)
                        .min(tracks.len().saturating_sub(height));
                    for (i, t) in tracks.iter().enumerate().skip(start).take(height) {
                        println!("{} {t}", if i == cursor { "▶" } else { " " });
                    }
                    println!("↑↓/strum: move   Enter/green: select   Esc/red: back");
                }
                io::stdout().flush().map_err(|e| e.to_string())?;
                redraw = false;
            }
            let mut action = None;
            for (id, d) in self.devices.iter_mut().enumerate() {
                if d.guitar.is_none() && d.keyboard.is_none() {
                    continue;
                }
                if claiming {
                    d.repeat = MenuRepeat::default();
                }
                let keys = d.events(true, |_, before, held, dir| {
                    if let Some(down) = dir {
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
                    } else if held & !before & 2 != 0 {
                        action = Some((id, KeyCode::Esc));
                    } else if held & !before & 1 != 0 && !claiming {
                        action = Some((id, KeyCode::Enter));
                    }
                });
                if d.quit {
                    return Ok(None);
                }
                match keys {
                    Ok(keys) => {
                        for k in keys {
                            action = Some((id, k));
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
                        }));
                    }
                    redraw = true;
                }
                _ => {}
            }
            std::thread::sleep(Duration::from_millis(16));
        }
    }

    pub fn play<T>(
        &mut self,
        setup: Setup,
        play: impl FnOnce(&mut [Inputs; 2], [String; 2]) -> Result<T, String>,
    ) -> Result<T, String> {
        let names = setup.ids.map(|id| self.name(id).unwrap().to_owned());
        let mut players = setup.ids.map(|id| std::mem::take(&mut self.devices[id]));
        if !setup.ids.contains(&0) {
            players[0].keyboard = self.devices[0].keyboard.take();
            players[0].admin_keys = true;
        }
        let result = play(&mut players, names);
        if players[0].admin_keys {
            self.devices[0].keyboard = players[0].keyboard.take();
            players[0].admin_keys = false;
        }
        for (id, d) in setup.ids.into_iter().zip(players) {
            self.devices[id] = d;
        }
        result
    }
}

pub struct Setup {
    ids: [usize; 2],
    pub tracks: [Selection; 2],
}

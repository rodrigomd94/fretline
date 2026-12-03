use super::{Board, Stop, board, clock_at, playback, scroll_rate, timeline};
use crate::{
    audio::SongAudio,
    game::{Game, Mode, Note},
    input::{CouchInputs, Inputs},
    instrument::Selection,
};
use crossterm::{event::KeyCode, terminal};
use std::{
    io::{self, Write},
    path::Path,
    time::Duration,
};

const MIN_SIZE: (u16, u16) = (72, 12);

fn fits((w, h): (u16, u16)) -> bool {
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
        clock: (f64, std::time::Instant),
        now: f64,
        start: f64,
    ) -> io::Result<bool> {
        let keys = input.events(false, |when, _, held, strum| {
            let at = clock_at(clock, when);
            if at >= start {
                self.game.input(&self.notes, at, held, strum.is_some());
            }
        })?;
        self.game.advance(&self.notes, now);
        self.game
            .whammy(&self.notes, now, input.whammy().unwrap_or(0));
        if keys.contains(&KeyCode::Enter) {
            self.game.activate(now);
        }
        Ok(keys.iter().any(|k| *k != KeyCode::Enter))
    }
}

fn band(players: &[Player; 2]) -> u64 {
    players[0].game.score + players[1].game.score
}

pub fn play_couch(
    dir: &Path,
    choices: &[Selection],
    inputs: &mut Inputs,
) -> Result<Option<u64>, String> {
    let mut display = crate::attach::Host::open().ok();
    CouchInputs::session(inputs, |pool| {
        let Some(setup) = pool.setup(choices, display.as_mut())? else {
            return Ok(None);
        };
        let tracks = setup.tracks;
        pool.play(setup, |devices, names| {
            run(dir, tracks, devices, names, display.as_mut())
        })
    })
}

fn run(
    dir: &Path,
    choices: [Selection; 2],
    devices: &mut [Inputs; 2],
    names: [String; 2],
    mut display: Option<&mut crate::attach::Host>,
) -> Result<Option<u64>, String> {
    if !fits(terminal::size().map_err(|e| e.to_string())?) {
        return Err(
            "Enlarge the terminal to at least 72 columns × 12 rows for both highways.".into(),
        );
    }
    let mut chart = crate::load_chart(dir)?;
    chart.timing.offset += f64::from(crate::calibrate::offset_ms()?) / 1000.;
    let audio = SongAudio::discover(dir)?;
    let mode = crate::settings::mode()?;
    let rate = scroll_rate()?;
    let color = std::env::var_os("NO_COLOR").is_none();
    let load = |choice: Selection, device: String| {
        let track = chart
            .tracks
            .get(&choice.part)
            .and_then(|levels| levels.get(choice.level))
            .filter(|t| !t.is_empty())
            .ok_or("Selected track is no longer available")?;
        let mut game = Game::default();
        game.mode = mode;
        Ok::<_, String>(Player {
            device,
            choice,
            notes: timeline(&chart.timing, track),
            game,
        })
    };
    let [p1, p2] = names;
    let mut players = [load(choices[0], p1)?, load(choices[1], p2)?];
    let mut start = 0.;
    let mut layout = None;
    loop {
        let stop = playback(&audio, start, None, |out, clock, now| {
            let size = terminal::size()?;
            if !fits(size) {
                return Ok(Some(Stop::Paused(now.max(start))));
            }
            let mut pause = false;
            for (p, input) in players.iter_mut().zip(&mut *devices) {
                pause |= p.step(input, clock, now, start)?;
                if input.quit {
                    return Ok(Some(Stop::Quit));
                }
            }
            if pause {
                return Ok(Some(Stop::Paused(now.max(start))));
            }
            let frame = CouchFrame {
                players: &players,
                controls: devices.each_ref().map(|d| (d.held(), d.whammy())),
                now,
                rate,
                color,
            };
            let attached = display
                .as_mut()
                .is_some_and(|d| d.tick(|size, bytes| frame.draw(bytes, size, Some(1))));
            if layout != Some((size, attached)) {
                write!(out, "\x1b[2J")?;
                layout = Some((size, attached));
            }
            frame.draw(out, size, attached.then_some(0))?;
            Ok(None)
        })?;
        match stop {
            Stop::Quit | Stop::Failed => return Ok(None),
            Stop::Paused(at) => {
                println!(
                    "\x1b[2J\x1b[HCOUCH CO-OP / PAUSED   {at:.2}s\nEnter/green: resume   Esc/red: library\nBoth highways need at least 72 columns × 12 rows."
                );
                if !confirm(
                    devices,
                    true,
                    display.as_deref_mut(),
                    b"\x1b[2J\x1b[HCOUCH CO-OP / PAUSED - resume on the host",
                )? {
                    return Ok(None);
                }
                for (p, d) in players.iter_mut().zip(&mut *devices) {
                    d.clear_keys();
                    p.game.sync_frets(at, d.held());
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
    println!("\x1b[2J\x1b[HCOUCH CO-OP / RESULTS   Band score: {total}\n");
    for (i, p) in players.iter().enumerate() {
        let g = &p.game;
        println!(
            "P{} {} · {}\n  {} pts · {} / {} hits · Best combo {}\n",
            i + 1,
            p.device,
            p.choice,
            g.score,
            g.hits,
            g.hits + g.misses,
            g.best_combo
        );
    }
    println!("Enter/green or Esc/red: library   ·   No solo records saved");
    let result = format!(
        "\x1b[2J\x1b[HP2 RESULTS: {} pts   Band score: {total}",
        players[1].game.score
    );
    confirm(devices, false, display, result.as_bytes())?;
    Ok(Some(total))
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
            let keys = d
                .events(true, |_, before, held, _| {
                    let press = held & !before;
                    if press & 2 != 0 {
                        choose = Some(false);
                    } else if press & 1 != 0 {
                        choose = Some(true);
                    }
                })
                .map_err(|e| e.to_string())?;
            if d.quit || keys.contains(&KeyCode::Esc) || choose == Some(false) {
                return Ok(false);
            }
            if (keys.contains(&KeyCode::Enter) || choose == Some(true))
                && (!resume || fits(terminal::size().map_err(|e| e.to_string())?))
            {
                return Ok(true);
            }
        }
        std::thread::sleep(Duration::from_millis(15));
    }
}

struct CouchFrame<'a> {
    players: &'a [Player; 2],
    controls: [(u8, Option<u8>); 2],
    now: f64,
    rate: u8,
    color: bool,
}
impl CouchFrame<'_> {
    fn draw(
        &self,
        out: &mut impl Write,
        (w, h): (u16, u16),
        only: Option<usize>,
    ) -> io::Result<()> {
        let Self {
            players,
            controls,
            now,
            rate,
            color,
        } = *self;
        write!(
            out,
            "\x1b[HCOUCH CO-OP  /  {}   Band: {}   {now:.2}s   Start/P/Esc: pause\x1b[K",
            players[0].game.mode.name(),
            band(players)
        )?;
        let count = usize::from(h) - 7;
        let width = usize::from(w) / if only.is_some() { 1 } else { 2 };
        for (i, p) in players.iter().enumerate() {
            if only.is_some_and(|id| id != i) {
                continue;
            }
            let col = 1 + if only.is_some() { 0 } else { i * width } + (width - 36) / 2;
            let g = &p.game;
            write!(
                out,
                "\x1b[2;{col}HP{} {:.12} · {}\x1b[K",
                i + 1,
                p.device,
                p.choice
            )?;
            let (held, whammy) = controls[i];
            // Reuse the solo board glyphs and hit feedback. Position each complete
            // row explicitly; no newlines at the edge of the terminal.
            let mut rows = Vec::new();
            board(
                &mut rows,
                &p.notes,
                now,
                Some((g, held, "", whammy)),
                Board {
                    color,
                    rows_per_second: rate,
                    count,
                    pad: 0,
                    side: false,
                },
            )?;
            for (j, row) in rows.split_inclusive(|b| *b == b'\n').enumerate() {
                write!(out, "\x1b[{};{col}H", j + 3)?;
                out.write_all(row.strip_suffix(b"\n").unwrap_or(row))?;
            }
            write!(
                out,
                "\x1b[{};{col}H{} pts · {} combo · ×{}\x1b[K",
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
                write!(
                    out,
                    "Power {}% {}",
                    g.power.percent(),
                    if g.power.active() {
                        "ACTIVE"
                    } else if g.power.ready() {
                        "READY"
                    } else {
                        ""
                    }
                )?;
            } else {
                write!(out, "Timing {:.1}%", g.timing_percent())?;
            }
            write!(out, "\x1b[K")?;
        }
        write!(
            out,
            "\x1b[{h};1H{}\x1b[K",
            match only {
                Some(1) => "P2 display only · Focus the host for keyboard input",
                Some(_) => "P2 on second monitor · Keep keyboard focus here",
                None => "Keyboard: A S D F G + Space   ·   No fail",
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
        let frame = CouchFrame {
            players: &players,
            controls: [(1, None), (2, None)],
            now: 1.,
            rate: 20,
            color: false,
        };
        frame.draw(&mut screen, MIN_SIZE, None).unwrap();
        let screen = String::from_utf8(screen).unwrap();
        assert!(screen.contains("Band: 150"));
        assert!(screen.contains("\x1b[2;1HP1 Keyboard · Lead Guitar · Expert"));
        assert!(screen.contains("\x1b[2;37HP2 Guitar BT · Rhythm Guitar · Expert"));
        assert!(screen.contains("==▶ (G) [_]") && screen.contains("==▶ [_] (R)"));
        assert!(screen.contains("1H50 pts") && screen.contains("37H100 pts"));
        assert!(!screen.contains('\n'));
        for i in 0..2 {
            let mut single = Vec::new();
            frame.draw(&mut single, MIN_SIZE, Some(i)).unwrap();
            let single = String::from_utf8(single).unwrap();
            assert_eq!(single.contains("Lead Guitar"), i == 0);
            assert_eq!(single.contains("Rhythm Guitar"), i == 1);
            assert!(single.contains("Band: 150"));
        }
    }
}

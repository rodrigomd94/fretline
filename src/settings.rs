use crate::game::Mode;
use crate::input::Inputs;
use crossterm::event::KeyCode;
use std::{
    fs,
    io::{self, Write},
    time::Duration,
};

fn parse_fps(raw: &str) -> Result<u16, String> {
    raw.trim()
        .parse::<u16>()
        .ok()
        .filter(|n| (15..=120).contains(n))
        .ok_or_else(|| "FPS must be 15–120".into())
}
fn saved_fps() -> Result<u16, String> {
    let Some(root) = crate::config_dir() else {
        return Ok(60);
    };
    match fs::read_to_string(root.join("fps")) {
        Ok(raw) => parse_fps(&raw),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(60),
        Err(e) => Err(e.to_string()),
    }
}
pub fn fps() -> Result<u16, String> {
    match std::env::var("FRETLINE_FPS") {
        Ok(raw) => parse_fps(&raw),
        Err(std::env::VarError::NotPresent) => saved_fps(),
        Err(_) => Err("Invalid FRETLINE_FPS".into()),
    }
}
fn save_fps(value: u16) -> Result<(), String> {
    let root = crate::config_dir().ok_or("No user config directory")?;
    fs::create_dir_all(&root)
        .and_then(|()| fs::write(root.join("fps"), value.to_string()))
        .map_err(|e| e.to_string())
}

pub fn mode() -> Result<Mode, String> {
    let Some(root) = crate::config_dir() else {
        return Ok(Mode::Standard);
    };
    match fs::read_to_string(root.join("game_mode")) {
        Ok(s) => match s.trim() {
            "Accuracy" => Ok(Mode::Accuracy),
            "Standard" => Ok(Mode::Standard),
            _ => Err("Unknown saved game mode".into()),
        },
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Mode::Standard),
        Err(e) => Err(e.to_string()),
    }
}
fn toggle_mode() -> Result<(), String> {
    let next = match mode()? {
        Mode::Standard => Mode::Accuracy,
        Mode::Accuracy => Mode::Standard,
    };
    let dir = crate::config_dir().ok_or("No config directory")?;
    fs::create_dir_all(&dir)
        .and_then(|()| fs::write(dir.join("game_mode"), next.name()))
        .map_err(|e| e.to_string())
}

pub fn fail_enabled() -> Result<bool, String> {
    let Some(root) = crate::config_dir() else {
        return Ok(false);
    };
    match fs::read_to_string(root.join("song_failure")) {
        Ok(s) => s
            .trim()
            .parse()
            .map_err(|_| "Invalid saved song failure setting".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(e) => Err(e.to_string()),
    }
}
fn toggle_failure() -> Result<(), String> {
    let enabled = !fail_enabled()?;
    let root = crate::config_dir().ok_or("No config directory")?;
    fs::create_dir_all(&root)
        .and_then(|()| fs::write(root.join("song_failure"), enabled.to_string()))
        .map_err(|e| e.to_string())
}

fn controller_menu(inputs: &mut Inputs) -> Result<String, String> {
    use crate::guitar::LABELS;
    use std::time::Instant;
    if inputs.binding_rows().is_none() {
        return Ok("No connected guitar. Connect it and reopen the library.".into());
    }
    let mut row = 0;
    let test = LABELS.len();
    let mut testing = None::<Instant>;
    let mut status = String::new();
    let mut previous = String::new();
    loop {
        let Some(rows) = inputs.binding_rows() else {
            return Ok("Guitar disconnected.".into());
        };
        let mut screen = String::from(
            "FRETLINE / CONTROLLER MAPPINGS\n\n  Action       Assignment                       Live\n",
        );
        for (i, (assignment, state)) in rows.iter().enumerate() {
            screen += &format!(
                "{} {:<12} {:<32} {state}\n",
                if i == row { "▶" } else { " " },
                LABELS[i],
                assignment
            );
        }
        screen += &format!(
            "{} Test inputs\n{} Back\n\n{status}\n",
            if row == test { "▶" } else { " " },
            if row == test + 1 { "▶" } else { " " }
        );
        if testing.is_some() {
            screen += "TEST: try frets, both strums, Start and whammy. Esc ends test; auto-return in 10s.";
        } else {
            screen += "↑↓/strum: move   Enter/green: edit   T: test   Esc/red: back";
        }
        if screen != previous {
            print!(
                "\x1b[H{}\x1b[J",
                screen.lines().collect::<Vec<_>>().join("\x1b[K\n")
            );
            io::stdout().flush().map_err(|e| e.to_string())?;
            previous = screen;
        }
        let mut moves = Vec::new();
        let keys = inputs
            .events(true, |_, before, held, dir| {
                if testing.is_some() {
                    if let Some(d) = dir {
                        status = format!("Last input: {}", LABELS[if d { 6 } else { 5 }]);
                    } else if let Some(i) = (0..5).find(|i| held & !before & (1 << i) != 0) {
                        status = format!("Last input: {}", LABELS[i]);
                    }
                } else if let Some(d) = dir {
                    moves.push(if d { KeyCode::Down } else { KeyCode::Up });
                } else if held & !before & 1 != 0 {
                    moves.push(KeyCode::Enter);
                } else if held & !before & 2 != 0 {
                    moves.push(KeyCode::Esc);
                }
            })
            .map_err(|e| e.to_string())?;
        if inputs.quit {
            return Ok(String::new());
        }
        if let Some(start) = testing {
            if keys.contains(&KeyCode::F(2)) {
                status = "Last input: Start".into();
            }
            if start.elapsed() >= Duration::from_secs(10) || keys.contains(&KeyCode::Esc) {
                testing = None;
            }
        } else {
            for key in moves.into_iter().chain(keys) {
                match key {
                    KeyCode::Down => row = (row + 1) % (test + 2),
                    KeyCode::Up => row = (row + test + 1) % (test + 2),
                    KeyCode::Esc => return Ok(String::new()),
                    KeyCode::Enter if row == test + 1 => return Ok(String::new()),
                    KeyCode::Char('t' | 'T') | KeyCode::Enter
                        if row == test || key != KeyCode::Enter =>
                    {
                        testing = Some(Instant::now());
                        status.clear();
                        break;
                    }
                    KeyCode::Enter => {
                        println!(
                            "\n{} for {}. Esc cancels (10s timeout).",
                            if row == 8 {
                                "Move the rested whammy bar"
                            } else {
                                "Press the desired control"
                            },
                            LABELS[row]
                        );
                        if row < 7 {
                            println!(
                                "Choosing another compatible fret/strum swaps the two assignments."
                            );
                        }
                        io::stdout().flush().map_err(|e| e.to_string())?;
                        status = inputs.bind(row).unwrap_or_else(|e| e);
                        previous.clear();
                        break;
                    }
                    _ => {}
                }
            }
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

pub fn menu(inputs: &mut Inputs) -> Result<(), String> {
    let mut row = 0usize;
    let mut status = String::new();
    let mut redraw = true;
    loop {
        if redraw {
            println!("\x1b[2J\x1b[HFRETLINE / SETTINGS\n");
            let rate = saved_fps()?;
            let refresh = format!(
                "Refresh rate: {rate} FPS{}",
                if std::env::var_os("FRETLINE_FPS").is_some() {
                    " (environment override active)"
                } else {
                    ""
                }
            );
            for (i, label) in [
                refresh.as_str(),
                "Calibrate audio timing",
                "Controller mappings",
                &format!("Game mode: {}", mode()?.name()),
                &format!(
                    "Fail on empty rock meter: {}",
                    if fail_enabled()? { "ON" } else { "OFF" }
                ),
                "Back to library",
            ]
            .iter()
            .enumerate()
            {
                println!("{} {label}", if i == row { "▶" } else { " " });
            }
            println!(
                "\n{status}\n↑↓/strum: move   Enter/green: select or cycle FPS   Esc/red: back"
            );
            io::stdout().flush().map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut actions = Vec::new();
        let keys = inputs
            .events(true, |_, before, held, dir| {
                if let Some(d) = dir {
                    actions.push(if d { KeyCode::Down } else { KeyCode::Up });
                } else if held & !before & 2 != 0 {
                    actions.push(KeyCode::Esc);
                } else if held & !before & 1 != 0 {
                    actions.push(KeyCode::Enter);
                }
            })
            .map_err(|e| e.to_string())?;
        if inputs.quit {
            return Ok(());
        }
        for k in actions.into_iter().chain(keys) {
            match k {
                KeyCode::Up => row = (row + 5) % 6,
                KeyCode::Down => row = (row + 1) % 6,
                KeyCode::Esc | KeyCode::F(2) => return Ok(()),
                KeyCode::Enter => match row {
                    0 => {
                        let v = saved_fps()?;
                        let next = [15, 30, 45, 60, 90, 120]
                            .into_iter()
                            .find(|&x| x > v)
                            .unwrap_or(15);
                        save_fps(next)?;
                        status = "Refresh rate saved.".into();
                    }
                    1 => {
                        print!("\x1b[2J\x1b[H");
                        io::stdout().flush().map_err(|e| e.to_string())?;
                        status = crate::calibrate::with_inputs(inputs).unwrap_or_else(|e| e);
                    }
                    2 => {
                        status = controller_menu(inputs)?;
                    }
                    3 => {
                        toggle_mode()?;
                        status = "Game mode saved.".into();
                    }
                    4 => {
                        toggle_failure()?;
                        status = "Song failure setting saved.".into();
                    }
                    _ => return Ok(()),
                },
                _ => continue,
            }
            redraw = true;
        }
        if inputs.quit {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

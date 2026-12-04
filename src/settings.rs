use crate::{game::Mode, input::Inputs, instrument::FretMask, theme::Theme};
use crossterm::event::KeyCode;
use std::{
    fmt::Write as _,
    fs,
    io::{self, Write},
    time::{Duration, Instant},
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
    crate::atomic_write(&root.join("fps"), value.to_string().as_bytes()).map_err(|e| e.to_string())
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

fn save_mode(next: Mode) -> Result<(), String> {
    let dir = crate::config_dir().ok_or("No config directory")?;
    crate::atomic_write(&dir.join("game_mode"), next.name().as_bytes()).map_err(|e| e.to_string())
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

fn save_failure(enabled: bool) -> Result<(), String> {
    let root = crate::config_dir().ok_or("No config directory")?;
    crate::atomic_write(&root.join("song_failure"), enabled.to_string().as_bytes())
        .map_err(|e| e.to_string())
}

fn saved_theme() -> Result<Theme, String> {
    let Some(root) = crate::config_dir() else {
        return Ok(Theme::Default);
    };
    match fs::read_to_string(root.join("theme")) {
        Ok(s) => Theme::parse(&s).ok_or_else(|| "Unknown saved theme".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Theme::Default),
        Err(e) => Err(e.to_string()),
    }
}

pub fn theme() -> Result<Theme, String> {
    match std::env::var("FRETLINE_THEME") {
        Ok(raw) => Theme::parse(&raw).ok_or_else(|| {
            "FRETLINE_THEME must be default, crt, amber, synthwave, or stealth".into()
        }),
        Err(std::env::VarError::NotPresent) => saved_theme(),
        Err(_) => Err("Invalid FRETLINE_THEME".into()),
    }
}

pub fn save_theme(next: Theme) -> Result<(), String> {
    let root = crate::config_dir().ok_or("No config directory")?;
    crate::atomic_write(&root.join("theme"), next.cli_name().as_bytes()).map_err(|e| e.to_string())
}

fn controller_menu(inputs: &mut Inputs) -> Result<String, String> {
    use crate::guitar::LABELS;
    if inputs.binding_rows().is_none() {
        return Ok("No connected guitar. Connect it and reopen the library.".into());
    }
    let mut row = 0;
    let test = LABELS.len();
    let mut testing = None::<Instant>;
    let mut status = String::new();
    let mut redraw = true;
    let mut screen = String::with_capacity(1024);
    loop {
        if redraw {
            let Some(rows) = inputs.binding_rows() else {
                return Ok("Guitar disconnected.".into());
            };
            screen.clear();
            screen.push_str(
                "\x1b[HFRETLINE / CONTROLLER MAPPINGS\x1b[K\n\x1b[K\n  Action       Assignment                       Live\x1b[K\n",
            );
            for (i, (assignment, state)) in rows.iter().enumerate() {
                let _ = writeln!(
                    screen,
                    "{} {:<12} {:<32} {state}\x1b[K",
                    if i == row { "▶" } else { " " },
                    LABELS[i],
                    assignment
                );
            }
            let _ = writeln!(
                screen,
                "{} Test inputs\x1b[K\n{} Back\x1b[K\n\x1b[K\n{status}\x1b[K",
                if row == test { "▶" } else { " " },
                if row == test + 1 { "▶" } else { " " }
            );
            if testing.is_some() {
                screen.push_str(
                    "TEST: try frets, strums, Start, Whammy and Star power. Esc ends test; auto-return in 10s.\x1b[K\x1b[J",
                );
            } else {
                screen.push_str(
                    "↑↓/strum: move   Enter/green: edit   T: test   Esc/red: back\x1b[K\x1b[J",
                );
            }
            let mut out = io::stdout().lock();
            out.write_all(screen.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut moves = Vec::new();
        let batch = inputs
            .events(true, |_, before, held, dir| {
                let press = held.rising_edges(before);
                if testing.is_some() {
                    if let Some(d) = dir {
                        status = format!("Last input: {}", LABELS[if d { 6 } else { 5 }]);
                    } else if let Some(i) = (0..5).find(|&i| press.contains_lane(i)) {
                        status = format!("Last input: {}", LABELS[i]);
                    }
                } else if let Some(d) = dir {
                    moves.push(if d { KeyCode::Down } else { KeyCode::Up });
                } else if press.contains(FretMask::GREEN) {
                    moves.push(KeyCode::Enter);
                } else if press.contains(FretMask::RED) {
                    moves.push(KeyCode::Esc);
                }
            })
            .map_err(|e| e.to_string())?;
        if inputs.quit {
            return Ok(String::new());
        }
        if batch.guitar_activity || batch.resized {
            redraw = true;
        }
        if let Some(start) = testing {
            if batch.start_pressed {
                status = "Last input: Start".into();
                redraw = true;
            }
            if batch.power_pressed {
                status = "Last input: Star power".into();
                redraw = true;
            }
            if start.elapsed() >= Duration::from_secs(10) || batch.keys.contains(&KeyCode::Esc) {
                testing = None;
                redraw = true;
            }
        } else {
            for key in moves.into_iter().chain(batch.keys) {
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
                        redraw = true;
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
                        redraw = true;
                        break;
                    }
                    _ => continue,
                }
                redraw = true;
            }
        }
        if !redraw {
            let timeout =
                testing.map(|start| Duration::from_secs(10).saturating_sub(start.elapsed()));
            inputs.wait(timeout);
            if let Some(start) = testing
                && start.elapsed() >= Duration::from_secs(10)
            {
                testing = None;
                redraw = true;
            }
        }
    }
}

fn edit_song_server(inputs: &mut Inputs) -> Result<(String, bool), String> {
    let initial = crate::remote::saved()?;
    let mut value = initial.clone().unwrap_or_default();
    let mut message = String::new();
    let mut redraw = true;
    loop {
        if redraw {
            let mut out = io::stdout().lock();
            write!(
                out,
                "\x1b[HSONG SERVER\x1b[K\n\x1b[K\nBase URL: {value}▏\x1b[K\n\x1b[K\nEnter: save   Empty URL: local library   Esc: cancel\x1b[K\n{message}\x1b[K\x1b[J"
            )
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let batch = inputs
            .events(true, |_, _, _, _| {})
            .map_err(|e| e.to_string())?;
        if inputs.quit {
            return Ok((String::new(), false));
        }
        if batch.resized {
            redraw = true;
        }
        for key in batch.keys {
            match key {
                KeyCode::Esc => return Ok(("Unchanged.".into(), false)),
                KeyCode::Char(c) if c.is_ascii_graphic() && value.len() < 2048 => value.push(c),
                KeyCode::Backspace => {
                    value.pop();
                }
                KeyCode::Enter => {
                    let setting = if value.trim().is_empty() {
                        "off"
                    } else {
                        value.trim()
                    };
                    match crate::remote::configure(Some(setting.as_ref())) {
                        Ok(()) => {
                            let updated = crate::remote::saved()?;
                            let changed = updated != initial;
                            return Ok((
                                if changed {
                                    "Song server updated; reloading library.".into()
                                } else {
                                    "Song server unchanged.".into()
                                },
                                changed,
                            ));
                        }
                        Err(e) => message = e,
                    }
                }
                _ => continue,
            }
            redraw = true;
        }
        if !redraw {
            inputs.wait(None);
        }
    }
}

pub struct SettingsOutcome {
    pub server_changed: bool,
    pub mode: Mode,
    pub theme: Theme,
}

pub fn menu(inputs: &mut Inputs) -> Result<SettingsOutcome, String> {
    let mut rate = saved_fps()?;
    let mut current_mode = mode()?;
    let mut current_theme = saved_theme()?;
    let mut failure = fail_enabled()?;
    let mut server = crate::remote::saved()?;
    let mut offset = crate::calibrate::saved_offset_ms()?;
    let fps_env = std::env::var_os("FRETLINE_FPS").is_some();
    let theme_env = std::env::var_os("FRETLINE_THEME").is_some();
    let offset_env = std::env::var("FRETLINE_OFFSET_MS").ok();
    let mut server_changed = false;

    const ITEM_COUNT: usize = 8;
    let mut row = 0usize;
    let mut status = String::new();
    let mut redraw = true;
    let mut screen = String::with_capacity(1024);
    loop {
        if redraw {
            screen.clear();
            screen.push_str("\x1b[HFRETLINE / SETTINGS\x1b[K\n\x1b[K\n");
            let refresh = format!(
                "Refresh rate: {rate} FPS{}",
                if fps_env {
                    " (environment override active)"
                } else {
                    ""
                }
            );
            let theme_label = format!(
                "Theme: {}{}",
                current_theme.name(),
                if theme_env {
                    " (environment override active)"
                } else {
                    ""
                }
            );
            let calibrate_label = match &offset_env {
                Some(raw) => format!("Calibrate audio timing (saved: {offset:+} ms, env: {raw})"),
                None => format!("Calibrate audio timing (current: {offset:+} ms)"),
            };
            let mode_label = format!("Game mode: {}", current_mode.name());
            let fail_label = format!(
                "Fail on empty rock meter: {}",
                if failure { "ON" } else { "OFF" }
            );
            let server_label = format!(
                "Song server: {}",
                server.as_deref().unwrap_or("off (local library)")
            );
            for (i, label) in [
                refresh.as_str(),
                theme_label.as_str(),
                calibrate_label.as_str(),
                "Controller mappings",
                mode_label.as_str(),
                fail_label.as_str(),
                server_label.as_str(),
                "Back to library",
            ]
            .iter()
            .enumerate()
            {
                let _ = writeln!(screen, "{} {label}\x1b[K", if i == row { "▶" } else { " " });
            }
            let _ = write!(
                screen,
                "\x1b[K\n{status}\x1b[K\n↑↓/strum: move   Enter/green: select or cycle   Esc/red: back\x1b[K\x1b[J"
            );
            let mut out = io::stdout().lock();
            out.write_all(screen.as_bytes())
                .and_then(|()| out.flush())
                .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut actions = Vec::new();
        let batch = inputs
            .events(true, |_, before, held, dir| {
                let press = held.rising_edges(before);
                if let Some(d) = dir {
                    actions.push(if d { KeyCode::Down } else { KeyCode::Up });
                } else if press.contains(FretMask::RED) {
                    actions.push(KeyCode::Esc);
                } else if press.contains(FretMask::GREEN) {
                    actions.push(KeyCode::Enter);
                }
            })
            .map_err(|e| e.to_string())?;
        let active_theme = theme().unwrap_or(current_theme);
        if inputs.quit || batch.start_pressed {
            return Ok(SettingsOutcome {
                server_changed,
                mode: current_mode,
                theme: active_theme,
            });
        }
        if batch.resized {
            redraw = true;
        }
        for k in actions.into_iter().chain(batch.keys) {
            match k {
                KeyCode::Up => row = (row + ITEM_COUNT - 1) % ITEM_COUNT,
                KeyCode::Down => row = (row + 1) % ITEM_COUNT,
                KeyCode::Esc | KeyCode::F(2) => {
                    return Ok(SettingsOutcome {
                        server_changed,
                        mode: current_mode,
                        theme: theme().unwrap_or(current_theme),
                    });
                }
                KeyCode::Enter => match row {
                    0 => {
                        rate = [15, 30, 45, 60, 90, 120]
                            .into_iter()
                            .find(|&x| x > rate)
                            .unwrap_or(15);
                        save_fps(rate)?;
                        status = "Refresh rate saved.".into();
                    }
                    1 => {
                        current_theme = current_theme.next();
                        save_theme(current_theme)?;
                        status = format!("Theme set to {}.", current_theme.name());
                    }
                    2 => {
                        print!("\x1b[2J\x1b[H");
                        io::stdout().flush().map_err(|e| e.to_string())?;
                        status = crate::calibrate::with_inputs(inputs).unwrap_or_else(|e| e);
                        offset = crate::calibrate::saved_offset_ms().unwrap_or(offset);
                    }
                    3 => {
                        status = controller_menu(inputs)?;
                    }
                    4 => {
                        current_mode = match current_mode {
                            Mode::Standard => Mode::Accuracy,
                            Mode::Accuracy => Mode::Standard,
                        };
                        save_mode(current_mode)?;
                        status = "Game mode saved.".into();
                    }
                    5 => {
                        failure = !failure;
                        save_failure(failure)?;
                        status = "Song failure setting saved.".into();
                    }
                    6 => {
                        let (msg, changed) = edit_song_server(inputs)?;
                        status = msg;
                        if changed {
                            server = crate::remote::saved()?;
                            server_changed = true;
                        }
                    }
                    _ => {
                        return Ok(SettingsOutcome {
                            server_changed,
                            mode: current_mode,
                            theme: theme().unwrap_or(current_theme),
                        });
                    }
                },
                _ => continue,
            }
            redraw = true;
        }
        if inputs.quit {
            return Ok(SettingsOutcome {
                server_changed,
                mode: current_mode,
                theme: theme().unwrap_or(current_theme),
            });
        }
        if !redraw {
            inputs.wait(None);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_fps_within_supported_bounds() {
        assert_eq!(parse_fps("60").unwrap(), 60);
        assert_eq!(parse_fps(" 15\n").unwrap(), 15);
        assert_eq!(parse_fps("120").unwrap(), 120);
        assert!(parse_fps("14").is_err());
        assert!(parse_fps("121").is_err());
        assert!(parse_fps("abc").is_err());
    }
}

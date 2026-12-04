use crate::{game::Mode, input::Inputs, instrument::FretMask, theme::Theme};
use crossterm::event::KeyCode;
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    fmt::Write as _,
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::{Duration, Instant},
};

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LocalLibrary {
    pub path: PathBuf,
    pub enabled: bool,
}

fn expand_tilde(raw: &str) -> PathBuf {
    let trimmed = raw.trim();
    if let Some(rest) = trimmed.strip_prefix("~/")
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home).join(rest);
    }
    if trimmed == "~"
        && let Some(home) = std::env::var_os("HOME")
    {
        return PathBuf::from(home);
    }
    PathBuf::from(trimmed)
}

fn validate_library_dir(raw: &str) -> Result<PathBuf, String> {
    let expanded = expand_tilde(raw);
    if expanded.as_os_str().is_empty() {
        return Err("Folder path cannot be empty.".into());
    }
    let canon = expanded
        .canonicalize()
        .map_err(|e| format!("{}: {e}", expanded.display()))?;
    fs::read_dir(&canon).map_err(|e| format!("{}: {e}", canon.display()))?;
    Ok(canon)
}

fn saved_libraries_in(root: &Path) -> Result<Vec<LocalLibrary>, String> {
    let json_path = root.join("libraries.json");
    match fs::read_to_string(&json_path) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("Invalid libraries.json: {e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => {
            // Migrate legacy single-library file transparently.
            match fs::read(root.join("library")) {
                Ok(bytes) if !bytes.is_empty() => {
                    use std::os::unix::ffi::OsStringExt;
                    let path = PathBuf::from(std::ffi::OsString::from_vec(bytes));
                    Ok(vec![LocalLibrary {
                        path,
                        enabled: true,
                    }])
                }
                Ok(_) => Ok(Vec::new()),
                Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(Vec::new()),
                Err(e) => Err(e.to_string()),
            }
        }
        Err(e) => Err(e.to_string()),
    }
}

fn save_libraries_in(root: &Path, libs: &[LocalLibrary]) -> Result<(), String> {
    let json = serde_json::to_string_pretty(libs).map_err(|e| e.to_string())?;
    crate::atomic_write(&root.join("libraries.json"), json.as_bytes())
        .map_err(|e| e.to_string())?;
    // Keep legacy `~/.config/fretline/library` synced to the first enabled folder for compatibility.
    let legacy = root.join("library");
    if let Some(first) = libs.iter().find(|l| l.enabled) {
        use std::os::unix::ffi::OsStrExt;
        let _ = crate::atomic_write(&legacy, first.path.as_os_str().as_bytes());
    } else {
        let _ = fs::remove_file(&legacy);
    }
    Ok(())
}

pub fn saved_libraries() -> Result<Vec<LocalLibrary>, String> {
    let Some(root) = crate::config_dir() else {
        return Ok(Vec::new());
    };
    saved_libraries_in(&root)
}

pub fn save_libraries(libs: &[LocalLibrary]) -> Result<(), String> {
    let root = crate::config_dir().ok_or("No config directory")?;
    save_libraries_in(&root, libs)
}

/// Canonicalize, validate, and remember a CLI library path (adding or enabling it in `libraries.json`).
pub fn remember_cli_library(path: &Path) -> Result<PathBuf, String> {
    let canon = path
        .canonicalize()
        .map_err(|e| format!("{}: {e}", path.display()))?;
    fs::read_dir(&canon).map_err(|e| format!("{}: {e}", canon.display()))?;
    if let Ok(mut libs) = saved_libraries() {
        if let Some(existing) = libs.iter_mut().find(|l| l.path == canon) {
            existing.enabled = true;
        } else {
            libs.push(LocalLibrary {
                path: canon.clone(),
                enabled: true,
            });
        }
        if let Err(e) = save_libraries(&libs) {
            eprintln!("Cannot remember library: {e}");
        }
    }
    Ok(canon)
}

pub fn server_enabled() -> Result<bool, String> {
    let Some(root) = crate::config_dir() else {
        return Ok(true);
    };
    match fs::read_to_string(root.join("song_server_enabled")) {
        Ok(s) => s
            .trim()
            .parse()
            .map_err(|_| "Invalid saved song_server_enabled setting".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save_server_enabled(enabled: bool) -> Result<(), String> {
    let root = crate::config_dir().ok_or("No config directory")?;
    crate::atomic_write(
        &root.join("song_server_enabled"),
        enabled.to_string().as_bytes(),
    )
    .map_err(|e| e.to_string())
}

pub fn sources_summary(libs: &[LocalLibrary], server: Option<&str>, server_on: bool) -> String {
    let local_count = libs.iter().filter(|l| l.enabled).count();
    let has_server = server.is_some() && server_on;
    match (local_count, has_server) {
        (0, false) => "none enabled".into(),
        (0, true) => "server only".into(),
        (n, false) => format!("{n} local"),
        (n, true) => format!("{n} local + server"),
    }
}

pub const DEFAULT_PROFILE: &str = "Default";

fn profile_slug(name: &str) -> String {
    name.trim()
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || c == '-' || c == '_' {
                c.to_ascii_lowercase()
            } else {
                '_'
            }
        })
        .collect()
}

pub fn validate_profile_name(raw: &str) -> Result<String, String> {
    let name = raw.trim();
    if name.is_empty() {
        return Err("Profile name cannot be empty.".into());
    }
    if name.chars().count() > 24 {
        return Err("Profile name must be 24 characters or fewer.".into());
    }
    if name.eq_ignore_ascii_case(DEFAULT_PROFILE) {
        return Err("Default profile already exists.".into());
    }
    if !name
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || matches!(c, ' ' | '-' | '_'))
    {
        return Err("Use letters, numbers, spaces, '-' or '_'.".into());
    }
    let slug = profile_slug(name);
    if slug.is_empty() || slug.chars().all(|c| c == '_') {
        return Err("Profile name needs at least one letter or digit.".into());
    }
    Ok(name.to_owned())
}

fn saved_profiles_in(root: &Path) -> Result<Vec<String>, String> {
    let mut profiles = vec![DEFAULT_PROFILE.to_owned()];
    match fs::read_to_string(root.join("profiles.json")) {
        Ok(raw) => {
            let custom: Vec<String> =
                serde_json::from_str(&raw).map_err(|e| format!("Invalid profiles.json: {e}"))?;
            for name in custom {
                if !name.eq_ignore_ascii_case(DEFAULT_PROFILE)
                    && !profiles.iter().any(|p| p.eq_ignore_ascii_case(&name))
                {
                    profiles.push(name);
                }
            }
        }
        Err(e) if e.kind() == io::ErrorKind::NotFound => {}
        Err(e) => return Err(e.to_string()),
    }
    Ok(profiles)
}

fn save_profiles_in(root: &Path, profiles: &[String]) -> Result<(), String> {
    let custom: Vec<&String> = profiles
        .iter()
        .filter(|p| !p.eq_ignore_ascii_case(DEFAULT_PROFILE))
        .collect();
    let json = serde_json::to_string_pretty(&custom).map_err(|e| e.to_string())?;
    crate::atomic_write(&root.join("profiles.json"), json.as_bytes()).map_err(|e| e.to_string())
}

fn active_profile_in(root: &Path) -> String {
    let Ok(raw) = fs::read_to_string(root.join("active_profile")) else {
        return DEFAULT_PROFILE.to_owned();
    };
    let name = raw.trim();
    if name.is_empty() || name.eq_ignore_ascii_case(DEFAULT_PROFILE) {
        return DEFAULT_PROFILE.to_owned();
    }
    let profiles = saved_profiles_in(root).unwrap_or_default();
    profiles
        .into_iter()
        .find(|p| p.eq_ignore_ascii_case(name))
        .unwrap_or_else(|| DEFAULT_PROFILE.to_owned())
}

fn save_active_profile_in(root: &Path, name: &str) -> Result<(), String> {
    crate::atomic_write(&root.join("active_profile"), name.as_bytes()).map_err(|e| e.to_string())
}

pub fn active_profile() -> String {
    let Some(root) = crate::config_dir() else {
        return DEFAULT_PROFILE.to_owned();
    };
    active_profile_in(&root)
}

pub fn active_profile_slug() -> Option<String> {
    let name = active_profile();
    if name.eq_ignore_ascii_case(DEFAULT_PROFILE) {
        None
    } else {
        Some(profile_slug(&name))
    }
}

fn favorites_path(root: &Path, slug: Option<&str>) -> PathBuf {
    match slug {
        Some(s) => root.join("profiles").join(s).join("favorites.json"),
        None => root.join("favorites.json"),
    }
}

pub fn saved_favorites() -> Result<BTreeSet<String>, String> {
    let Some(root) = crate::config_dir() else {
        return Ok(BTreeSet::new());
    };
    let slug = active_profile_slug();
    match fs::read_to_string(favorites_path(&root, slug.as_deref())) {
        Ok(raw) => serde_json::from_str(&raw).map_err(|e| format!("Invalid favorites.json: {e}")),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(BTreeSet::new()),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save_favorites(favs: &BTreeSet<String>) -> Result<(), String> {
    let root = crate::config_dir().ok_or("No config directory")?;
    let slug = active_profile_slug();
    let json = serde_json::to_string_pretty(favs).map_err(|e| e.to_string())?;
    crate::atomic_write(&favorites_path(&root, slug.as_deref()), json.as_bytes())
        .map_err(|e| e.to_string())
}

pub fn preview_audio_enabled() -> Result<bool, String> {
    let Some(root) = crate::config_dir() else {
        return Ok(true);
    };
    match fs::read_to_string(root.join("library_preview_audio")) {
        Ok(s) => s
            .trim()
            .parse()
            .map_err(|_| "Invalid saved library_preview_audio setting".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.to_string()),
    }
}

fn save_preview_audio(enabled: bool) -> Result<(), String> {
    let root = crate::config_dir().ok_or("No config directory")?;
    crate::atomic_write(
        &root.join("library_preview_audio"),
        enabled.to_string().as_bytes(),
    )
    .map_err(|e| e.to_string())
}

pub fn visualizer_enabled() -> Result<bool, String> {
    if let Ok(raw) = std::env::var("FRETLINE_VISUALIZER") {
        return match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "on" | "yes" => Ok(true),
            "0" | "false" | "off" | "no" => Ok(false),
            _ => Err("FRETLINE_VISUALIZER must be 0 or 1".into()),
        };
    }
    let Some(root) = crate::config_dir() else {
        return Ok(true);
    };
    match fs::read_to_string(root.join("audio_visualizer")) {
        Ok(s) => s
            .trim()
            .parse()
            .map_err(|_| "Invalid saved audio_visualizer setting".into()),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(true),
        Err(e) => Err(e.to_string()),
    }
}

pub fn save_visualizer(enabled: bool) -> Result<(), String> {
    let root = crate::config_dir().ok_or("No config directory")?;
    crate::atomic_write(
        &root.join("audio_visualizer"),
        enabled.to_string().as_bytes(),
    )
    .map_err(|e| e.to_string())
}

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

fn edit_local_path(inputs: &mut Inputs, initial: Option<&Path>) -> Result<Option<PathBuf>, String> {
    let mut value = initial
        .map(|p| p.to_string_lossy().into_owned())
        .unwrap_or_default();
    let mut message = String::new();
    let mut redraw = true;
    let title = if initial.is_some() {
        "EDIT LOCAL SONG LIBRARY"
    } else {
        "ADD LOCAL SONG LIBRARY"
    };
    loop {
        if redraw {
            let mut out = io::stdout().lock();
            write!(
                out,
                "\x1b[H{title}\x1b[K\n\x1b[K\nFolder path: {value}▏\x1b[K\n\x1b[K\nEnter: save (supports ~/)   Esc: cancel\x1b[K\n{message}\x1b[K\x1b[J"
            )
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let batch = inputs
            .events(true, |_, _, _, _| {})
            .map_err(|e| e.to_string())?;
        if inputs.quit {
            return Ok(None);
        }
        if batch.resized {
            redraw = true;
        }
        for key in batch.keys {
            match key {
                KeyCode::Esc => return Ok(None),
                KeyCode::Char(c) if !c.is_control() && value.len() < 4096 => value.push(c),
                KeyCode::Backspace => {
                    value.pop();
                }
                KeyCode::Enter => match validate_library_dir(&value) {
                    Ok(canon) => return Ok(Some(canon)),
                    Err(e) => message = e,
                },
                _ => continue,
            }
            redraw = true;
        }
        if !redraw {
            inputs.wait(None);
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
                "\x1b[HSONG SERVER\x1b[K\n\x1b[K\nBase URL: {value}▏\x1b[K\n\x1b[K\nEnter: save   Empty URL: remove server   Esc: cancel\x1b[K\n{message}\x1b[K\x1b[J"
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
                            if updated.is_some() {
                                let _ = save_server_enabled(true);
                            }
                            let changed = updated != initial;
                            return Ok((
                                if changed {
                                    "Song server updated.".into()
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

fn libraries_menu(inputs: &mut Inputs) -> Result<(String, bool), String> {
    let mut libs = saved_libraries()?;
    let mut server = crate::remote::saved()?;
    let mut srv_on = server_enabled()?;
    let mut changed = false;
    let mut row = 0usize;
    let mut status = String::new();
    let mut redraw = true;
    let mut screen = String::with_capacity(1024);
    loop {
        let server_row = libs.len();
        let add_row = server_row + 1;
        let edit_srv_row = add_row + 1;
        let back_row = edit_srv_row + 1;
        let total = back_row + 1;
        row = row.min(total - 1);

        if redraw {
            screen.clear();
            let summary = sources_summary(&libs, server.as_deref(), srv_on);
            let _ = writeln!(
                screen,
                "\x1b[HFRETLINE / SONG LIBRARIES  ({summary})\x1b[K\n\x1b[K"
            );
            for (i, lib) in libs.iter().enumerate() {
                let mark = if lib.enabled { "✓" } else { " " };
                let _ = writeln!(
                    screen,
                    "{} [{mark}] Local   {}\x1b[K",
                    if i == row { "▶" } else { " " },
                    lib.path.display()
                );
            }
            let srv_mark = if server.is_some() && srv_on {
                "✓"
            } else {
                " "
            };
            let srv_text = server.as_deref().unwrap_or("(not configured)");
            let _ = writeln!(
                screen,
                "{} [{srv_mark}] Server  {srv_text}\x1b[K",
                if row == server_row { "▶" } else { " " }
            );
            screen.push_str("\x1b[K\n");
            for (i, label) in [
                (add_row, "+ Add local song folder"),
                (edit_srv_row, "✎ Edit song server URL"),
                (back_row, "← Back to settings"),
            ] {
                let _ = writeln!(screen, "{} {label}\x1b[K", if i == row { "▶" } else { " " });
            }
            let _ = write!(
                screen,
                "\x1b[K\n{status}\x1b[K\nSpace/Enter/Green: toggle or choose · E: edit · D/Del: remove · Esc/Red: back\x1b[K\x1b[J"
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
        if inputs.quit || batch.start_pressed {
            return Ok((
                if changed {
                    "Song sources updated; reloading library.".into()
                } else {
                    String::new()
                },
                changed,
            ));
        }
        if batch.resized {
            redraw = true;
        }
        for k in actions.into_iter().chain(batch.keys) {
            match k {
                KeyCode::Up => row = (row + total - 1) % total,
                KeyCode::Down => row = (row + 1) % total,
                KeyCode::Esc => {
                    return Ok((
                        if changed {
                            "Song sources updated; reloading library.".into()
                        } else {
                            String::new()
                        },
                        changed,
                    ));
                }
                KeyCode::Char(' ') | KeyCode::Enter => {
                    if row < libs.len() {
                        libs[row].enabled = !libs[row].enabled;
                        save_libraries(&libs)?;
                        changed = true;
                        status = format!(
                            "{}: {}",
                            if libs[row].enabled {
                                "Enabled"
                            } else {
                                "Disabled"
                            },
                            libs[row].path.display()
                        );
                    } else if row == server_row {
                        if server.is_some() {
                            srv_on = !srv_on;
                            save_server_enabled(srv_on)?;
                            changed = true;
                            status = if srv_on {
                                "Song server enabled (combines with checked local folders).".into()
                            } else {
                                "Song server paused.".into()
                            };
                        } else {
                            let (msg, srv_changed) = edit_song_server(inputs)?;
                            status = msg;
                            if srv_changed {
                                server = crate::remote::saved()?;
                                srv_on = server_enabled()?;
                                changed = true;
                            }
                        }
                    } else if row == add_row {
                        if let Some(path) = edit_local_path(inputs, None)? {
                            if let Some(existing) = libs.iter_mut().find(|l| l.path == path) {
                                existing.enabled = true;
                                status = format!("Already listed — enabled {}", path.display());
                            } else {
                                libs.push(LocalLibrary {
                                    path: path.clone(),
                                    enabled: true,
                                });
                                status = format!("Added {}", path.display());
                            }
                            save_libraries(&libs)?;
                            changed = true;
                        }
                    } else if row == edit_srv_row {
                        let (msg, srv_changed) = edit_song_server(inputs)?;
                        status = msg;
                        if srv_changed {
                            server = crate::remote::saved()?;
                            srv_on = server_enabled()?;
                            changed = true;
                        }
                    } else {
                        return Ok((
                            if changed {
                                "Song sources updated; reloading library.".into()
                            } else {
                                String::new()
                            },
                            changed,
                        ));
                    }
                }
                KeyCode::Char('e' | 'E') => {
                    if row < libs.len() {
                        let current = libs[row].path.clone();
                        if let Some(updated) = edit_local_path(inputs, Some(&current))?
                            && updated != current
                        {
                            // Avoid duplicates if editing to match another existing entry.
                            if libs
                                .iter()
                                .enumerate()
                                .any(|(idx, l)| idx != row && l.path == updated)
                            {
                                status = format!("{} is already listed.", updated.display());
                            } else {
                                libs[row].path = updated.clone();
                                save_libraries(&libs)?;
                                changed = true;
                                status = format!("Updated folder to {}", updated.display());
                            }
                        }
                    } else if row == server_row || row == edit_srv_row {
                        let (msg, srv_changed) = edit_song_server(inputs)?;
                        status = msg;
                        if srv_changed {
                            server = crate::remote::saved()?;
                            srv_on = server_enabled()?;
                            changed = true;
                        }
                    }
                }
                KeyCode::Char('d' | 'D') | KeyCode::Delete | KeyCode::Backspace => {
                    if row < libs.len() {
                        let removed = libs.remove(row);
                        save_libraries(&libs)?;
                        changed = true;
                        status = format!("Removed {}", removed.path.display());
                    } else if row == server_row && server.is_some() {
                        crate::remote::configure(Some("off".as_ref()))?;
                        server = None;
                        changed = true;
                        status = "Removed song server.".into();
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

fn edit_profile_name(inputs: &mut Inputs) -> Result<Option<String>, String> {
    let mut value = String::new();
    let mut message = String::new();
    let mut redraw = true;
    loop {
        if redraw {
            let mut out = io::stdout().lock();
            write!(
                out,
                "\x1b[HNEW PLAYER PROFILE\x1b[K\n\x1b[K\nProfile name: {value}▏\x1b[K\n\x1b[K\nEnter: create   Esc: cancel\x1b[K\n{message}\x1b[K\x1b[J"
            )
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let batch = inputs
            .events(true, |_, _, _, _| {})
            .map_err(|e| e.to_string())?;
        if inputs.quit {
            return Ok(None);
        }
        if batch.resized {
            redraw = true;
        }
        for key in batch.keys {
            match key {
                KeyCode::Esc => return Ok(None),
                KeyCode::Char(c) if !c.is_control() && value.chars().count() < 24 => value.push(c),
                KeyCode::Backspace => {
                    value.pop();
                }
                KeyCode::Enter => match validate_profile_name(&value) {
                    Ok(valid) => return Ok(Some(valid)),
                    Err(e) => message = e,
                },
                _ => continue,
            }
            redraw = true;
        }
        if !redraw {
            inputs.wait(None);
        }
    }
}

fn profiles_menu(inputs: &mut Inputs) -> Result<(String, bool), String> {
    let root = crate::config_dir().ok_or("No config directory")?;
    let mut profiles = saved_profiles_in(&root)?;
    let mut active = active_profile_in(&root);
    let mut row = profiles
        .iter()
        .position(|p| p.eq_ignore_ascii_case(&active))
        .unwrap_or(0);
    let mut changed = false;
    let mut status = String::new();
    let mut redraw = true;
    let mut screen = String::with_capacity(1024);
    loop {
        let add_row = profiles.len();
        let back_row = profiles.len() + 1;
        let total = profiles.len() + 2;
        if row >= total {
            row = total - 1;
        }
        if redraw {
            screen.clear();
            screen.push_str("\x1b[HFRETLINE / PLAYER PROFILES\x1b[K\n\x1b[K\n");
            screen.push_str(
                "Each profile keeps its own personal bests, PB ghosts, and favorites.\x1b[K\n\x1b[K\n",
            );
            for (i, name) in profiles.iter().enumerate() {
                let mark = if name.eq_ignore_ascii_case(&active) {
                    "[ACTIVE]"
                } else {
                    "        "
                };
                let _ = writeln!(
                    screen,
                    "{} {mark} {name}\x1b[K",
                    if i == row { "▶" } else { " " }
                );
            }
            let _ = writeln!(
                screen,
                "{} + Create new profile...\x1b[K",
                if row == add_row { "▶" } else { " " }
            );
            let _ = writeln!(
                screen,
                "{} Back to settings\x1b[K",
                if row == back_row { "▶" } else { " " }
            );
            let _ = write!(
                screen,
                "\x1b[K\n{status}\x1b[K\n↑↓/strum: move   Enter/green: switch   A: new   D: delete custom   Esc/red: back\x1b[K\x1b[J"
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
        if inputs.quit || batch.start_pressed {
            return Ok((format!("Active profile: {active}"), changed));
        }
        if batch.resized {
            redraw = true;
        }
        for k in actions.into_iter().chain(batch.keys) {
            match k {
                KeyCode::Up => row = (row + total - 1) % total,
                KeyCode::Down => row = (row + 1) % total,
                KeyCode::Esc => return Ok((format!("Active profile: {active}"), changed)),
                KeyCode::Char('a' | 'A') => {
                    if let Some(name) = edit_profile_name(inputs)? {
                        if profiles.iter().any(|p| p.eq_ignore_ascii_case(&name)) {
                            status = format!("Profile '{name}' already exists.");
                        } else {
                            profiles.push(name.clone());
                            save_profiles_in(&root, &profiles)?;
                            active = name.clone();
                            save_active_profile_in(&root, &active)?;
                            row = profiles.len() - 1;
                            changed = true;
                            status = format!("Created and switched to profile '{name}'.");
                        }
                    }
                }
                KeyCode::Char('d' | 'D') | KeyCode::Delete if row < profiles.len() => {
                    if row == 0 {
                        status = "Cannot delete the Default profile.".into();
                    } else {
                        let removed = profiles.remove(row);
                        save_profiles_in(&root, &profiles)?;
                        if active.eq_ignore_ascii_case(&removed) {
                            active = DEFAULT_PROFILE.to_owned();
                            save_active_profile_in(&root, &active)?;
                            changed = true;
                        }
                        status = format!("Removed profile '{removed}' from list.");
                    }
                }
                KeyCode::Enter => {
                    if row < profiles.len() {
                        let picked = profiles[row].clone();
                        if !picked.eq_ignore_ascii_case(&active) {
                            active = picked.clone();
                            save_active_profile_in(&root, &active)?;
                            changed = true;
                        }
                        status = format!("Switched to profile '{active}'.");
                    } else if row == add_row {
                        if let Some(name) = edit_profile_name(inputs)? {
                            if profiles.iter().any(|p| p.eq_ignore_ascii_case(&name)) {
                                status = format!("Profile '{name}' already exists.");
                            } else {
                                profiles.push(name.clone());
                                save_profiles_in(&root, &profiles)?;
                                active = name.clone();
                                save_active_profile_in(&root, &active)?;
                                row = profiles.len() - 1;
                                changed = true;
                                status = format!("Created and switched to profile '{name}'.");
                            }
                        }
                    } else {
                        return Ok((format!("Active profile: {active}"), changed));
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
    pub sources_changed: bool,
    pub profile_changed: bool,
    pub preview_audio: bool,
    pub mode: Mode,
    pub theme: Theme,
}

pub fn menu(inputs: &mut Inputs) -> Result<SettingsOutcome, String> {
    let mut rate = saved_fps()?;
    let mut current_mode = mode()?;
    let mut current_theme = saved_theme()?;
    let mut failure = fail_enabled()?;
    let mut preview_audio = preview_audio_enabled()?;
    let mut visualizer = visualizer_enabled()?;
    let mut profile = active_profile();
    let mut libs = saved_libraries()?;
    let mut server = crate::remote::saved()?;
    let mut srv_on = server_enabled()?;
    let mut offset = crate::calibrate::saved_offset_ms()?;
    let fps_env = std::env::var_os("FRETLINE_FPS").is_some();
    let theme_env = std::env::var_os("FRETLINE_THEME").is_some();
    let offset_env = std::env::var("FRETLINE_OFFSET_MS").ok();
    let mut sources_changed = false;
    let mut profile_changed = false;

    const ITEM_COUNT: usize = 11;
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
            let preview_label = format!(
                "Library audio preview: {}",
                if preview_audio { "ON" } else { "OFF" }
            );
            let vis_label = format!(
                "Highway audio visualizer: {}",
                if visualizer { "ON" } else { "OFF" }
            );
            let profile_label = format!("Player profile: {profile}");
            let sources_label = format!(
                "Song libraries & server: {}",
                sources_summary(&libs, server.as_deref(), srv_on)
            );
            for (i, label) in [
                refresh.as_str(),
                theme_label.as_str(),
                calibrate_label.as_str(),
                "Controller mappings",
                mode_label.as_str(),
                fail_label.as_str(),
                preview_label.as_str(),
                vis_label.as_str(),
                profile_label.as_str(),
                sources_label.as_str(),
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
                sources_changed,
                profile_changed,
                preview_audio,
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
                        sources_changed,
                        profile_changed,
                        preview_audio,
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
                        preview_audio = !preview_audio;
                        save_preview_audio(preview_audio)?;
                        status = format!(
                            "Library audio preview {}.",
                            if preview_audio { "enabled" } else { "disabled" }
                        );
                    }
                    7 => {
                        visualizer = !visualizer;
                        save_visualizer(visualizer)?;
                        status = format!(
                            "Highway audio visualizer {}.",
                            if visualizer { "enabled" } else { "disabled" }
                        );
                    }
                    8 => {
                        let (msg, changed) = profiles_menu(inputs)?;
                        status = msg;
                        if changed {
                            profile = active_profile();
                            profile_changed = true;
                        }
                    }
                    9 => {
                        let (msg, changed) = libraries_menu(inputs)?;
                        status = msg;
                        if changed {
                            libs = saved_libraries()?;
                            server = crate::remote::saved()?;
                            srv_on = server_enabled()?;
                            sources_changed = true;
                        }
                    }
                    _ => {
                        return Ok(SettingsOutcome {
                            sources_changed,
                            profile_changed,
                            preview_audio,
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
                sources_changed,
                profile_changed,
                preview_audio,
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

    #[test]
    fn migrates_legacy_library_and_persists_multiple_sources() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path();
        fs::write(cfg.join("library"), "/tmp/old-songs").unwrap();

        let migrated = saved_libraries_in(cfg).unwrap();
        assert_eq!(
            migrated,
            vec![LocalLibrary {
                path: PathBuf::from("/tmp/old-songs"),
                enabled: true,
            }]
        );

        let updated = vec![
            LocalLibrary {
                path: PathBuf::from("/tmp/pack-a"),
                enabled: false,
            },
            LocalLibrary {
                path: PathBuf::from("/tmp/pack-b"),
                enabled: true,
            },
            LocalLibrary {
                path: PathBuf::from("/tmp/pack-c"),
                enabled: true,
            },
        ];
        save_libraries_in(cfg, &updated).unwrap();
        assert_eq!(saved_libraries_in(cfg).unwrap(), updated);
        assert_eq!(
            fs::read_to_string(cfg.join("library")).unwrap(),
            "/tmp/pack-b"
        );
        assert_eq!(
            sources_summary(&updated, Some("http://127.0.0.1:8787"), true),
            "2 local + server"
        );
        assert_eq!(
            sources_summary(&updated, Some("http://127.0.0.1:8787"), false),
            "2 local"
        );
        assert_eq!(
            sources_summary(&[], Some("http://127.0.0.1:8787"), true),
            "server only"
        );
    }

    #[test]
    fn profiles_validate_persist_and_isolate_paths() {
        let dir = tempfile::tempdir().unwrap();
        let cfg = dir.path();
        assert_eq!(active_profile_in(cfg), DEFAULT_PROFILE);
        assert_eq!(saved_profiles_in(cfg).unwrap(), vec!["Default"]);
        assert!(validate_profile_name("").is_err());
        assert!(validate_profile_name("default").is_err());
        assert!(validate_profile_name("../bad").is_err());
        assert_eq!(validate_profile_name("  Guest 1 ").unwrap(), "Guest 1");

        let list = vec!["Default".into(), "Guest 1".into()];
        save_profiles_in(cfg, &list).unwrap();
        save_active_profile_in(cfg, "Guest 1").unwrap();
        assert_eq!(saved_profiles_in(cfg).unwrap(), list);
        assert_eq!(active_profile_in(cfg), "Guest 1");
        assert_eq!(
            favorites_path(cfg, Some(&profile_slug("Guest 1"))),
            cfg.join("profiles/guest_1/favorites.json")
        );
        assert_eq!(favorites_path(cfg, None), cfg.join("favorites.json"));
    }
}

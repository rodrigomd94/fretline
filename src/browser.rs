use crate::{DIFFICULTIES, fields, input::Inputs};
use crossterm::event::KeyCode;
#[path = "library_ui.rs"]
mod ui;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::Duration,
};

struct Song {
    dir: PathBuf,
    title: String,
    levels: Vec<usize>,
    issue: Option<&'static str>,
}

fn describe(dir: &Path) -> Option<Song> {
    let chart = dir.join("notes.chart");
    let ini = dir.join("song.ini");
    if !chart.is_file() && !dir.join("notes.mid").is_file() && !ini.is_file() {
        return None;
    }
    let mut levels = Vec::new();
    let mut meta = crate::Metadata::default();
    let issue = if chart.is_file() || dir.join("notes.mid").is_file() {
        match crate::load_chart(dir) {
            Ok(chart) => {
                meta = chart.meta;
                let tracks = chart.tracks;
                levels.extend((0..4).filter(|&i| !tracks[i].is_empty()));
                if levels.is_empty() {
                    Some("no five-fret guitar")
                } else if crate::audio::SongAudio::discover(dir).is_err() {
                    Some("no supported audio")
                } else {
                    None
                }
            }
            Err(_) => Some("invalid or unsupported chart"),
        }
    } else {
        Some("missing chart")
    };
    if let Ok(text) = fs::read_to_string(ini) {
        for (section, key, value) in fields(&text) {
            if section.eq_ignore_ascii_case("song") {
                meta.field(key, value);
            }
        }
    }
    let name = meta.name.unwrap_or_else(|| {
        dir.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let title = meta
        .artist
        .map_or_else(|| name.clone(), |artist| format!("{artist} — {name}"));
    Some(Song {
        dir: dir.to_owned(),
        title: clean(&title),
        levels,
        issue,
    })
}

fn clean(text: &str) -> String {
    text.chars().filter(|c| !c.is_control()).collect()
}

fn scan(root: PathBuf, tx: mpsc::SyncSender<Song>) {
    let mut dirs = vec![root];
    while let Some(dir) = dirs.pop() {
        if let Some(song) = describe(&dir)
            && tx.send(song).is_err()
        {
            return;
        }
        let Ok(entries) = fs::read_dir(dir) else {
            continue;
        };
        let mut children: Vec<_> = entries
            .flatten()
            .filter(|e| e.file_type().is_ok_and(|t| t.is_dir()))
            .map(|e| e.path())
            .collect();
        children.sort_unstable();
        dirs.extend(children.into_iter().rev());
    }
}

fn root_path(arg: Option<&Path>) -> Result<PathBuf, String> {
    let config = crate::config_dir().map(|p| p.join("library"));
    let root = match arg {
        Some(p) => p.to_owned(),
        None => config
            .as_ref()
            .and_then(|p| fs::read(p).ok())
            .map(|bytes| {
                use std::os::unix::ffi::OsStringExt;
                PathBuf::from(std::ffi::OsString::from_vec(bytes))
            })
            .ok_or("First use: fretline browse <songs-folder>")?,
    };
    let root = root
        .canonicalize()
        .map_err(|e| format!("{}: {e}", root.display()))?;
    fs::read_dir(&root).map_err(|e| format!("{}: {e}", root.display()))?;
    if arg.is_some()
        && let Some(p) = config
    {
        use std::os::unix::ffi::OsStrExt;
        if let Err(e) = fs::create_dir_all(p.parent().unwrap())
            .and_then(|()| fs::write(p, root.as_os_str().as_bytes()))
        {
            eprintln!("Cannot remember library: {e}");
        }
    }
    Ok(root)
}

enum Action {
    Up,
    Down,
    Select,
    Back,
    Filter,
    Search,
    Settings,
    Text(char),
    Erase,
}

#[derive(Default)]
struct Filter {
    playable: bool,
    query: String,
    editing: bool,
}

impl Filter {
    fn matches(&self, song: &Song) -> bool {
        if self.playable && song.issue.is_some() {
            return false;
        }
        if self.query.is_empty() {
            return true;
        }
        let name = song.title.to_lowercase();
        self.query
            .split_whitespace()
            .all(|word| name.contains(&word.to_lowercase()))
    }

    fn rebuild(&self, songs: &[Song], visible: &mut Vec<usize>, cursor: &mut usize) {
        let old = visible.get(*cursor).copied();
        visible.clear();
        visible.extend((0..songs.len()).filter(|&i| self.matches(&songs[i])));
        *cursor = old
            .and_then(|i| visible.binary_search(&i).ok())
            .unwrap_or(0);
    }
}

fn keyboard_action(key: KeyCode) -> Option<Action> {
    Some(match key {
        KeyCode::F(2) => Action::Settings,
        KeyCode::F(3) => Action::Filter,
        KeyCode::Up => Action::Up,
        KeyCode::Down => Action::Down,
        KeyCode::Enter => Action::Select,
        KeyCode::Esc => Action::Back,
        KeyCode::Backspace => Action::Erase,
        KeyCode::Char(c) if !c.is_control() => Action::Text(c),
        _ => return None,
    })
}

fn move_cursor(index: usize, down: bool, len: usize) -> usize {
    if len == 0 {
        0
    } else if down {
        (index + 1) % len
    } else {
        (index + len - 1) % len
    }
}

pub fn run(arg: Option<&Path>) -> Result<(), String> {
    let root = root_path(arg)?;
    let (tx, rx) = mpsc::sync_channel(32);
    thread::spawn(move || scan(root, tx));
    let mut guitar = Inputs::connect().map_err(|e| e.to_string())?;
    let mut ui = ui::Screen::open().map_err(|e| e.to_string())?;
    let mut size = None;
    let mut songs: Vec<Song> = Vec::new();
    let mut visible = Vec::<usize>::new();
    let mut filter = Filter::default();
    let (mut cursor, mut difficulty) = (0usize, None::<usize>);
    let (mut scanning, mut redraw) = (true, true);
    let mut status = String::new();
    loop {
        if scanning {
            for _ in 0..32 {
                match rx.try_recv() {
                    Ok(s) => {
                        if filter.matches(&s) {
                            visible.push(songs.len());
                        }
                        songs.push(s);
                        redraw = true;
                    }
                    Err(mpsc::TryRecvError::Empty) => break,
                    Err(mpsc::TryRecvError::Disconnected) => {
                        scanning = false;
                        redraw = true;
                        break;
                    }
                }
            }
        }
        let new_size = ui.terminal.size().map_err(|e| e.to_string())?;
        if redraw || size != Some(new_size) {
            size = Some(new_size);
            let view = ui::View {
                songs: &songs,
                visible: &visible,
                filter: &filter,
                cursor,
                difficulty,
                scanning,
                status: &status,
            };
            ui.terminal
                .draw(|f| view.draw(f))
                .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut actions = Vec::new();
        let keys = guitar
            .events(true, |_, before, held, dir| {
                if let Some(d) = dir {
                    actions.push(if d { Action::Down } else { Action::Up });
                } else if held & !before & 2 != 0 {
                    actions.push(Action::Back);
                } else if held & !before & 1 != 0 {
                    actions.push(Action::Select);
                } else if held & !before & 4 != 0 {
                    actions.push(Action::Filter);
                } else if held & !before & 8 != 0 {
                    actions.push(Action::Settings);
                } else if held & !before & 16 != 0 {
                    actions.push(Action::Search);
                }
            })
            .map_err(|e| e.to_string())?;
        actions.extend(keys.into_iter().filter_map(keyboard_action));
        if guitar.quit {
            println!();
            return Ok(());
        }
        for a in actions {
            status.clear();
            redraw = true;
            let a = match a {
                Action::Erase if difficulty.is_some() || !filter.editing => Action::Back,
                Action::Text('/') if !filter.editing || difficulty.is_some() => Action::Search,
                other => other,
            };
            match a {
                Action::Search => {
                    difficulty = None;
                    filter.editing = true;
                }
                Action::Settings => {
                    crate::settings::menu(&mut guitar)?;
                    if guitar.quit {
                        return Ok(());
                    }
                    guitar.clear_keys();
                    ui.terminal.clear().map_err(|e| e.to_string())?;
                    break;
                }
                Action::Text(c) if difficulty.is_none() => {
                    filter.query.push(c);
                    filter.editing = true;
                    filter.rebuild(&songs, &mut visible, &mut cursor);
                }
                Action::Text(_) => {}
                Action::Erase => {
                    filter.query.pop();
                    filter.rebuild(&songs, &mut visible, &mut cursor);
                }
                Action::Filter => {
                    if difficulty.is_none() {
                        filter.playable = !filter.playable;
                        filter.rebuild(&songs, &mut visible, &mut cursor);
                    }
                }
                Action::Back if difficulty.is_some() => difficulty = None,
                Action::Back if filter.editing => {
                    filter.editing = false;
                    filter.query.clear();
                    filter.rebuild(&songs, &mut visible, &mut cursor);
                }
                Action::Back => {
                    println!();
                    return Ok(());
                }
                Action::Up | Action::Down => {
                    let down = matches!(a, Action::Down);
                    if let Some(d) = difficulty {
                        difficulty =
                            Some(move_cursor(d, down, songs[visible[cursor]].levels.len()));
                    } else {
                        cursor = move_cursor(cursor, down, visible.len());
                    }
                }
                Action::Select if !visible.is_empty() => {
                    let song = &songs[visible[cursor]];
                    if let Some(reason) = song.issue {
                        status = format!("Cannot play: {reason}");
                    } else if let Some(d) = difficulty {
                        let result =
                            crate::preview::play_selected(&song.dir, song.levels[d], &mut guitar);
                        // Playback draws outside Ratatui; invalidate its diff buffer.
                        ui.terminal.clear().map_err(|e| e.to_string())?;
                        if guitar.quit {
                            println!();
                            return Ok(());
                        }
                        guitar.clear_keys();
                        status = match result {
                            Ok(Some(card)) if card.failed => {
                                format!("Song failed · {} pts · {}", card.points, song.title)
                            }
                            Ok(Some(card)) => format!(
                                "{} pts · Best combo {} · {}",
                                card.points, card.best, song.title
                            ),
                            Ok(None) => format!("Stopped: {}", song.title),
                            Err(e) => format!("Could not play: {}", clean(&e)),
                        };
                        difficulty = None;
                        break;
                    } else {
                        difficulty = Some(0);
                    }
                }
                Action::Select => {}
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
}

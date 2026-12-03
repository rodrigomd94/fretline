use crate::{DIFFICULTIES, Instrument, fields, input::Inputs, instrument::Selection};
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
    parts: Vec<(Instrument, Vec<usize>)>,
    issue: Option<&'static str>,
}

impl Song {
    fn choices(&self) -> impl Iterator<Item = Selection> + '_ {
        self.parts.iter().flat_map(|&(part, ref levels)| {
            levels.iter().map(move |&level| Selection { part, level })
        })
    }
}

fn describe(dir: &Path) -> Option<Song> {
    let chart = dir.join("notes.chart");
    let ini = dir.join("song.ini");
    if !chart.is_file() && !dir.join("notes.mid").is_file() && !ini.is_file() {
        return None;
    }
    let mut parts = Vec::new();
    let mut meta = crate::Metadata::default();
    let issue = if chart.is_file() || dir.join("notes.mid").is_file() {
        match crate::load_chart(dir) {
            Ok(chart) => {
                meta = chart.meta;
                for (part, tracks) in chart.tracks {
                    parts.push((part, (0..4).filter(|&i| !tracks[i].is_empty()).collect()));
                }
                if parts.is_empty() {
                    Some("no supported five-fret parts")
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
        parts,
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
    Couch,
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
        KeyCode::F(4) => Action::Couch,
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

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Songs,
    Mode(usize),
    Instrument(usize),
    Difficulty { instrument: usize, cursor: usize },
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
    let (mut cursor, mut page) = (0usize, Page::Songs);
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
                page,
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
                Action::Select if page == Page::Mode(1) => Action::Couch,
                Action::Erase if page != Page::Songs || !filter.editing => Action::Back,
                Action::Text('/') if !filter.editing || page != Page::Songs => Action::Search,
                other => other,
            };
            match a {
                Action::Couch => {
                    if let Some(&i) = visible.get(cursor) {
                        if let Some(reason) = songs[i].issue {
                            status = format!("Cannot play: {reason}");
                        } else {
                            let song = &songs[i];
                            let result = crate::preview::play_couch(
                                &song.dir,
                                &song.choices().collect::<Vec<_>>(),
                                &mut guitar,
                            );
                            status = match result {
                                Ok(Some(score)) => format!("Band score: {score} · {}", song.title),
                                Ok(None) => "Couch session stopped".into(),
                                Err(e) => format!("Cannot play co-op: {}", clean(&e)),
                            };
                            ui.terminal.clear().map_err(|e| e.to_string())?;
                            if guitar.quit {
                                return Ok(());
                            }
                            page = Page::Songs;
                            break;
                        }
                    }
                }
                Action::Search => {
                    page = Page::Songs;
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
                Action::Text(c) if page == Page::Songs => {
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
                    if page == Page::Songs {
                        filter.playable = !filter.playable;
                        filter.rebuild(&songs, &mut visible, &mut cursor);
                    }
                }
                Action::Back if page != Page::Songs => {
                    page = match page {
                        Page::Difficulty { instrument, .. }
                            if songs[visible[cursor]].parts.len() > 1 =>
                        {
                            Page::Instrument(instrument)
                        }
                        Page::Instrument(_) | Page::Difficulty { .. } => Page::Mode(0),
                        _ => Page::Songs,
                    };
                }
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
                    match &mut page {
                        Page::Songs => cursor = move_cursor(cursor, down, visible.len()),
                        Page::Mode(i) => *i = move_cursor(*i, down, 2),
                        Page::Instrument(i) => {
                            *i = move_cursor(*i, down, songs[visible[cursor]].parts.len())
                        }
                        Page::Difficulty {
                            instrument,
                            cursor: d,
                        } => {
                            *d = move_cursor(
                                *d,
                                down,
                                songs[visible[cursor]].parts[*instrument].1.len(),
                            )
                        }
                    }
                }
                Action::Select if !visible.is_empty() => {
                    let song = &songs[visible[cursor]];
                    if let Some(reason) = song.issue {
                        status = format!("Cannot play: {reason}");
                    } else if let Page::Difficulty {
                        instrument,
                        cursor: d,
                    } = page
                    {
                        let (part, levels) = &song.parts[instrument];
                        let result = crate::preview::play_selected(
                            &song.dir,
                            Selection {
                                part: *part,
                                level: levels[d],
                            },
                            &mut guitar,
                        );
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
                        page = Page::Songs;
                        break;
                    } else {
                        page = match page {
                            Page::Songs => Page::Mode(0),
                            Page::Instrument(instrument) => Page::Difficulty {
                                instrument,
                                cursor: 0,
                            },
                            Page::Mode(0) if song.parts.len() == 1 => Page::Difficulty {
                                instrument: 0,
                                cursor: 0,
                            },
                            _ => Page::Instrument(0),
                        };
                    }
                }
                Action::Select => {}
            }
        }
        thread::sleep(Duration::from_millis(25));
    }
}

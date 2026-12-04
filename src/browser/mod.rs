pub mod ui;

use crate::{
    DIFFICULTIES, Instrument,
    art::{is_album_art_filename, load_thumbnail},
    audio::has_playable_audio,
    chart::{Chart, Metadata, SongFiles, scan_chart_from_files},
    clean_text,
    input::Inputs,
    instrument::{FretMask, Selection},
};
use crossterm::event::KeyCode;
use ratatui::text::Line;
use std::{
    fs,
    path::{Path, PathBuf},
    sync::mpsc,
    thread,
    time::{Duration, Instant},
};

struct Song {
    source: Source,
    title: String,
    title_lower: String,
    parts: Vec<(Instrument, Vec<usize>)>,
    hash: Option<u64>,
    art_path: Option<PathBuf>,
    issue: Option<&'static str>,
}

enum Source {
    Local(PathBuf),
    Remote(crate::remote::Entry),
}

struct SelectedChart {
    index: usize,
    dir: tempfile::TempDir,
    chart: Chart,
}

impl Song {
    fn prepare(
        &mut self,
        index: usize,
        selected: &mut Option<SelectedChart>,
    ) -> Result<(), String> {
        let Source::Remote(entry) = &self.source else {
            return Ok(());
        };
        if selected.as_ref().is_some_and(|c| c.index == index) {
            return Ok(());
        }
        let dir = entry.chart()?;
        let chart = crate::chart::load_chart(dir.path())?;
        self.parts = levels(&chart.tracks);
        self.hash = Some(chart.hash);
        if self.parts.is_empty() {
            self.issue = Some("no supported five-fret parts");
            return Err("no supported five-fret parts".into());
        }
        *selected = Some(SelectedChart { index, dir, chart });
        Ok(())
    }

    fn playback<'a>(
        &'a self,
        selected: &'a Option<SelectedChart>,
    ) -> (&'a Path, Option<&'a str>, Option<&'a Chart>) {
        match &self.source {
            Source::Local(dir) => (dir, None, None),
            Source::Remote(entry) => {
                let cached = selected
                    .as_ref()
                    .expect("chart prepared before track selection");
                (
                    cached.dir.path(),
                    Some(&entry.audio_url),
                    Some(&cached.chart),
                )
            }
        }
    }

    fn choices(&self) -> impl Iterator<Item = Selection> + '_ {
        self.parts.iter().flat_map(|&(part, ref levels)| {
            levels.iter().map(move |&level| Selection { part, level })
        })
    }
}

fn levels(tracks: &crate::Parts) -> Vec<(Instrument, Vec<usize>)> {
    tracks
        .iter()
        .map(|(&part, tracks)| (part, (0..4).filter(|&i| !tracks[i].is_empty()).collect()))
        .collect()
}

fn describe(
    dir: &Path,
    files: &SongFiles,
    audio_names: &[String],
    art_path: Option<PathBuf>,
) -> Option<Song> {
    if !files.has_any() {
        return None;
    }
    let mut parts = Vec::new();
    let mut meta = Metadata::default();
    let mut hash = None;
    let issue = if files.chart_path().is_some() {
        match scan_chart_from_files(files) {
            Ok(scan) => {
                meta = scan.meta;
                parts = scan.parts;
                hash = Some(scan.hash);
                if parts.is_empty() {
                    Some("no supported five-fret parts")
                } else if !has_playable_audio(audio_names.iter().map(String::as_str)) {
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
    if let Some(ini) = &files.ini
        && let Ok(text) = fs::read_to_string(ini)
    {
        meta.apply_ini(&text);
    }
    let name = meta.name.unwrap_or_else(|| {
        dir.file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned()
    });
    let title = clean_text(
        &meta
            .artist
            .map_or_else(|| name.clone(), |artist| format!("{artist} — {name}")),
    );
    let title_lower = title.to_lowercase();
    Some(Song {
        source: Source::Local(dir.to_owned()),
        title,
        title_lower,
        parts,
        hash,
        art_path,
        issue,
    })
}

/// Single-`read_dir` directory traversal: discovers chart/INI files, playable audio stems,
/// album art, and subdirectories in one pass per directory.
fn scan(root: PathBuf, tx: mpsc::SyncSender<Song>) {
    let mut dirs = vec![root];
    let mut audio_names = Vec::new();
    let mut children = Vec::new();
    while let Some(dir) = dirs.pop() {
        let Ok(entries) = fs::read_dir(&dir) else {
            continue;
        };
        let mut files = SongFiles::default();
        let mut art_path = None;
        audio_names.clear();
        children.clear();
        for entry in entries.flatten() {
            let Ok(ft) = entry.file_type() else {
                continue;
            };
            let path = entry.path();
            if ft.is_dir() {
                children.push(path);
            } else if (ft.is_file() || (ft.is_symlink() && path.is_file()))
                && let Ok(name) = entry.file_name().into_string()
            {
                if art_path.is_none() && is_album_art_filename(&name) {
                    art_path = Some(path.clone());
                }
                files.consider(&name, path);
                audio_names.push(name);
            }
        }
        if let Some(song) = describe(&dir, &files, &audio_names, art_path)
            && tx.send(song).is_err()
        {
            return;
        }
        children.sort_unstable();
        dirs.extend(children.drain(..).rev());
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
        if let Err(e) = crate::atomic_write(&p, root.as_os_str().as_bytes()) {
            eprintln!("Cannot remember library: {e}");
        }
    }
    Ok(root)
}

enum Action {
    Up,
    Down,
    PageUp,
    PageDown,
    Home,
    End,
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
    query_lower: String,
    editing: bool,
}

impl Filter {
    fn sync_lower(&mut self) {
        self.query_lower = self.query.to_lowercase();
    }

    fn matches(&self, song: &Song) -> bool {
        if self.playable && song.issue.is_some() {
            return false;
        }
        if self.query_lower.is_empty() {
            return true;
        }
        self.query_lower
            .split_whitespace()
            .all(|word| song.title_lower.contains(word))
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
        KeyCode::PageUp => Action::PageUp,
        KeyCode::PageDown => Action::PageDown,
        KeyCode::Home => Action::Home,
        KeyCode::End => Action::End,
        KeyCode::Enter => Action::Select,
        KeyCode::Esc => Action::Back,
        KeyCode::Backspace => Action::Erase,
        KeyCode::Char(c) if !c.is_control() => Action::Text(c),
        _ => return None,
    })
}

const fn move_cursor(index: usize, down: bool, len: usize) -> usize {
    if len == 0 {
        0
    } else if down {
        (index + 1) % len
    } else {
        (index + len - 1) % len
    }
}

fn page_cursor(index: usize, delta: isize, len: usize) -> usize {
    if len == 0 {
        0
    } else {
        index.saturating_add_signed(delta).min(len - 1)
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Page {
    Songs,
    Mode(usize),
    Instrument(usize),
    Difficulty { instrument: usize, cursor: usize },
}

struct LoadedSource {
    songs: Vec<Song>,
    rx: Option<mpsc::Receiver<Song>>,
    scanning: bool,
}

fn load_source(arg: Option<&Path>) -> Result<LoadedSource, String> {
    let server = match arg {
        None => crate::remote::saved()?,
        Some(p) => p
            .to_str()
            .filter(|s| s.starts_with("http://") || s.starts_with("https://"))
            .map(str::to_owned),
    };
    if let Some(url) = server {
        eprintln!("Fetching song catalog from {url}…");
        let catalog = crate::remote::catalog(&url)?;
        let mut songs: Vec<Song> = catalog
            .into_iter()
            .map(|e| {
                let title = clean_text(&e.title);
                let title_lower = title.to_lowercase();
                Song {
                    title,
                    title_lower,
                    source: Source::Remote(e),
                    parts: vec![],
                    hash: None,
                    art_path: None,
                    issue: None,
                }
            })
            .collect();
        songs.sort_by(|a, b| a.title_lower.cmp(&b.title_lower));
        Ok(LoadedSource {
            songs,
            rx: None,
            scanning: false,
        })
    } else {
        let root = root_path(arg)?;
        let (tx, rx) = mpsc::sync_channel(64);
        thread::spawn(move || scan(root, tx));
        Ok(LoadedSource {
            songs: Vec::new(),
            rx: Some(rx),
            scanning: true,
        })
    }
}

struct ArtCache {
    loaded_for: Option<PathBuf>,
    lines: Option<Vec<Line<'static>>>,
    pending_path: Option<PathBuf>,
    pending_since: Instant,
    in_flight: Option<PathBuf>,
    rx: mpsc::Receiver<(PathBuf, Option<Vec<Line<'static>>>)>,
    tx: mpsc::Sender<(PathBuf, Option<Vec<Line<'static>>>)>,
}

impl ArtCache {
    fn new() -> Self {
        let (tx, rx) = mpsc::channel();
        Self {
            loaded_for: None,
            lines: None,
            pending_path: None,
            pending_since: Instant::now(),
            in_flight: None,
            rx,
            tx,
        }
    }

    fn poll(&mut self, wanted: Option<&Path>) -> bool {
        let mut changed = false;
        while let Ok((path, lines)) = self.rx.try_recv() {
            if self.in_flight.as_deref() == Some(path.as_path()) {
                self.in_flight = None;
            }
            if wanted == Some(path.as_path()) {
                self.loaded_for = Some(path);
                self.lines = lines;
                changed = true;
            }
        }
        match wanted {
            None => {
                if self.lines.is_some() || self.loaded_for.is_some() {
                    self.lines = None;
                    self.loaded_for = None;
                    changed = true;
                }
                self.pending_path = None;
            }
            Some(p) if self.loaded_for.as_deref() == Some(p) => {
                self.pending_path = None;
            }
            Some(p) if self.in_flight.as_deref() == Some(p) => {}
            Some(p) => {
                if self.pending_path.as_deref() != Some(p) {
                    self.pending_path = Some(p.to_owned());
                    self.pending_since = Instant::now();
                } else if self.pending_since.elapsed() >= Duration::from_millis(80)
                    && self.in_flight.is_none()
                {
                    let path = p.to_owned();
                    let tx = self.tx.clone();
                    self.in_flight = Some(path.clone());
                    self.pending_path = None;
                    thread::spawn(move || {
                        let art = load_thumbnail(&path);
                        let _ = tx.send((path, art));
                    });
                }
            }
        }
        changed
    }

    fn next_wait(&self) -> Option<Duration> {
        if self.in_flight.is_some() {
            Some(Duration::from_millis(25))
        } else if self.pending_path.is_some() {
            Some(Duration::from_millis(80).saturating_sub(self.pending_since.elapsed()))
        } else {
            None
        }
    }

    fn current(&self, wanted: Option<&Path>) -> Option<&[Line<'static>]> {
        (wanted.is_some() && self.loaded_for.as_deref() == wanted)
            .then_some(self.lines.as_deref())
            .flatten()
    }
}

pub fn run(arg: Option<&Path>) -> Result<(), String> {
    let LoadedSource {
        mut songs,
        mut rx,
        mut scanning,
    } = load_source(arg)?;
    let mut guitar = Inputs::connect().map_err(|e| e.to_string())?;
    let mut ui = ui::Screen::open().map_err(|e| e.to_string())?;
    let mut game_mode = crate::settings::mode()?;
    let mut theme = crate::settings::theme()?;
    let mut art_cache = ArtCache::new();
    let mut visible: Vec<_> = (0..songs.len()).collect();
    let mut selected = None;
    let mut filter = Filter::default();
    let (mut cursor, mut page) = (0usize, Page::Songs);
    let mut redraw = true;
    let mut status = String::new();
    let mut page_step = 10isize;
    loop {
        if scanning && let Some(chan) = &rx {
            for _ in 0..64 {
                match chan.try_recv() {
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
                        // Sort local songs alphabetically once scanning finishes, keeping selection.
                        let current_title = visible.get(cursor).map(|&i| songs[i].title.clone());
                        songs.sort_by(|a, b| a.title_lower.cmp(&b.title_lower));
                        visible.clear();
                        visible.extend((0..songs.len()).filter(|&i| filter.matches(&songs[i])));
                        if let Some(t) = current_title {
                            cursor = visible
                                .iter()
                                .position(|&i| songs[i].title == t)
                                .unwrap_or(0);
                        } else {
                            cursor = 0;
                        }
                        selected = None;
                        redraw = true;
                        break;
                    }
                }
            }
            if !scanning {
                rx = None;
            }
        }
        let wanted_art = if ui.color {
            visible
                .get(cursor)
                .and_then(|&i| songs[i].art_path.as_deref())
        } else {
            None
        };
        if art_cache.poll(wanted_art) {
            redraw = true;
        }
        if redraw {
            let color = ui.color;
            let view = ui::View {
                songs: &songs,
                visible: &visible,
                filter: &filter,
                cursor,
                page,
                scanning,
                game_mode,
                theme,
                color,
                art: art_cache.current(wanted_art),
                status: &status,
            };
            let area = ui
                .terminal
                .draw(|f| view.draw(f))
                .map_err(|e| e.to_string())?
                .area;
            page_step = usize::from(area.height.saturating_sub(10).max(1)) as isize;
            redraw = false;
        }
        let mut actions = Vec::new();
        let batch = guitar
            .events(true, |_, before, held, dir| {
                let press = held.rising_edges(before);
                if let Some(d) = dir {
                    actions.push(if d { Action::Down } else { Action::Up });
                } else if press.contains(FretMask::RED) {
                    actions.push(Action::Back);
                } else if press.contains(FretMask::GREEN) {
                    actions.push(Action::Select);
                } else if press.contains(FretMask::YELLOW) {
                    actions.push(Action::Filter);
                } else if press.contains(FretMask::BLUE) {
                    actions.push(Action::Settings);
                } else if press.contains(FretMask::ORANGE) {
                    actions.push(Action::Search);
                }
            })
            .map_err(|e| e.to_string())?;
        if batch.resized {
            redraw = true;
        }
        if batch.start_pressed {
            actions.push(Action::Settings);
        }
        actions.extend(batch.keys.into_iter().filter_map(keyboard_action));
        if guitar.quit {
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
            if matches!(a, Action::Select | Action::Couch)
                && let Some(&i) = visible.get(cursor)
                && songs[i].issue.is_none()
                && let Err(e) = songs[i].prepare(i, &mut selected)
            {
                status = format!("Cannot load chart: {}", clean_text(&e));
                continue;
            }
            match a {
                Action::Couch => {
                    if let Some(&i) = visible.get(cursor) {
                        if let Some(reason) = songs[i].issue {
                            status = format!("Cannot play: {reason}");
                        } else {
                            let song = &songs[i];
                            let (dir, stream, _) = song.playback(&selected);
                            let result = crate::render::couch::play_couch(
                                dir,
                                stream,
                                &song.choices().collect::<Vec<_>>(),
                                &mut guitar,
                            );
                            status = match result {
                                Ok(Some(score)) => format!("Band score: {score} · {}", song.title),
                                Ok(None) => "Couch session stopped".into(),
                                Err(e) => format!("Cannot play co-op: {}", clean_text(&e)),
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
                    let outcome = crate::settings::menu(&mut guitar)?;
                    game_mode = outcome.mode;
                    theme = outcome.theme;
                    if guitar.quit {
                        return Ok(());
                    }
                    guitar.clear_keys();
                    if outcome.server_changed && arg.is_none() {
                        match load_source(None) {
                            Ok(loaded) => {
                                songs = loaded.songs;
                                rx = loaded.rx;
                                scanning = loaded.scanning;
                                visible = (0..songs.len()).collect();
                                selected = None;
                                filter = Filter::default();
                                cursor = 0;
                                page = Page::Songs;
                                status = "Library source reloaded.".into();
                            }
                            Err(e) => {
                                status = format!("Could not reload source: {}", clean_text(&e));
                            }
                        }
                    }
                    ui.terminal.clear().map_err(|e| e.to_string())?;
                    break;
                }
                Action::Text(c) if page == Page::Songs => {
                    filter.query.push(c);
                    filter.sync_lower();
                    filter.editing = true;
                    filter.rebuild(&songs, &mut visible, &mut cursor);
                }
                Action::Text(_) => {}
                Action::Erase => {
                    filter.query.pop();
                    filter.sync_lower();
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
                    filter.sync_lower();
                    filter.rebuild(&songs, &mut visible, &mut cursor);
                }
                Action::Back => return Ok(()),
                Action::PageUp if page == Page::Songs => {
                    cursor = page_cursor(cursor, -page_step, visible.len());
                }
                Action::PageDown if page == Page::Songs => {
                    cursor = page_cursor(cursor, page_step, visible.len());
                }
                Action::Home if page == Page::Songs => cursor = 0,
                Action::End if page == Page::Songs => {
                    cursor = visible.len().saturating_sub(1);
                }
                Action::PageUp | Action::PageDown | Action::Home | Action::End => {}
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
                        let (dir, stream, cached) = song.playback(&selected);
                        let result = crate::session::play_selected(
                            dir,
                            stream,
                            cached,
                            Selection {
                                part: *part,
                                level: levels[d],
                            },
                            &mut guitar,
                        );
                        // Playback draws outside Ratatui; invalidate its diff buffer and sync any mid-song theme change.
                        ui.terminal.clear().map_err(|e| e.to_string())?;
                        theme = crate::settings::theme().unwrap_or(theme);
                        if guitar.quit {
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
                            Err(e) => format!("Could not play: {}", clean_text(&e)),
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
        if !redraw {
            // 0 wakeups/sec when idle; poll briefly only while scanning or decoding art.
            let mut wait = scanning.then_some(Duration::from_millis(25));
            if let Some(art_wait) = art_cache.next_wait() {
                wait = Some(wait.map_or(art_wait, |w| w.min(art_wait)));
            }
            guitar.wait(wait);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fake_song(title: &str, issue: Option<&'static str>) -> Song {
        Song {
            source: Source::Local(PathBuf::new()),
            title: title.into(),
            title_lower: title.to_lowercase(),
            parts: vec![],
            hash: None,
            art_path: None,
            issue,
        }
    }

    #[test]
    fn filter_matches_any_word_order_and_preserves_selection() {
        let songs = vec![
            fake_song("Iron Maiden — Run to the Hills", None),
            fake_song(
                "DragonForce — Through the Fire and Flames",
                Some("no audio"),
            ),
            fake_song("Rush — YYZ", None),
        ];
        let mut visible = vec![0, 1, 2];
        let mut cursor = 2;
        let mut filter = Filter {
            playable: true,
            ..Default::default()
        };
        filter.rebuild(&songs, &mut visible, &mut cursor);
        assert_eq!(visible, vec![0, 2]);
        assert_eq!(cursor, 1);

        filter.query = "hills maiden".into();
        filter.sync_lower();
        filter.rebuild(&songs, &mut visible, &mut cursor);
        assert_eq!(visible, vec![0]);
        assert_eq!(cursor, 0);
    }

    #[test]
    fn describe_prefers_song_ini_over_chart_metadata() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("notes.chart"),
            "[Song]\nName = Raw\nResolution = 192\n[ExpertSingle]\n0 = N 0 0\n",
        )
        .unwrap();
        fs::write(
            dir.path().join("song.ini"),
            "[song]\nartist = Band\nname = Clean\n",
        )
        .unwrap();
        fs::write(dir.path().join("song.ogg"), b"").unwrap();
        let files = SongFiles::from_dir(dir.path()).unwrap();
        let song = describe(dir.path(), &files, &["song.ogg".into()], None).unwrap();
        assert_eq!(song.title, "Band — Clean");
        assert_eq!(song.issue, None);
        assert_eq!(song.parts, vec![(Instrument::Lead, vec![3])]);
        assert!(song.hash.is_some());
    }
}

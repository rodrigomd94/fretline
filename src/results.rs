use crate::{
    DIFFICULTIES, Instrument,
    game::Mode,
    input::Inputs,
    instrument::{FretMask, Selection},
};
use crossterm::event::KeyCode;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
};

pub struct ResultCard {
    pub mode: Mode,
    pub points: u64,
    pub best: usize,
    pub hits: usize,
    pub misses: usize,
    pub timing: f64,
    pub eligible: bool,
    pub failed: bool,
}

// Identify chart contents rather than a machine-specific library path. Version
// the rules so future multiplier/star-power changes don't compete with these PBs.
pub fn key_from_hash(hash: u64, choice: Selection, mode: Mode) -> String {
    let version = if mode == Mode::Standard { "v3" } else { "v1" };
    // Lead is the original record format; leave those filenames untouched.
    let prefix = match choice.part {
        Instrument::Lead => "",
        Instrument::Bass => "bass-",
        Instrument::Rhythm => "rhythm-",
        Instrument::Coop => "coop-",
    };
    let difficulty = DIFFICULTIES[choice.level];
    format!("{version}-{hash:016x}-{prefix}{difficulty}-{}", mode.name())
}

#[cfg(test)]
pub fn key(dir: &Path, choice: Selection, mode: Mode) -> io::Result<String> {
    let files = crate::chart::SongFiles::from_dir(dir)?;
    let path = files
        .chart_path()
        .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing chart"))?;
    let bytes = fs::read(path)?;
    Ok(key_from_hash(
        crate::chart::content_hash(&bytes),
        choice,
        mode,
    ))
}

fn record_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .map(|p| p.join("fretline/records"))
}

pub fn read_best(hash: u64, choice: Selection, mode: Mode) -> Option<u64> {
    let root = record_dir()?;
    let key = key_from_hash(hash, choice, mode);
    fs::read_to_string(root.join(key))
        .ok()
        .and_then(|s| s.trim().parse::<u64>().ok())
}

fn update(root: &Path, key: &str, points: u64) -> io::Result<Option<u64>> {
    fs::create_dir_all(root)?;
    let lock = fs::File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join(".lock"))?;
    lock.lock()?;
    let path = root.join(key);
    let previous = match fs::read_to_string(&path) {
        Ok(s) => Some(s.trim().parse::<u64>().map_err(io::Error::other)?),
        Err(e) if e.kind() == io::ErrorKind::NotFound => None,
        Err(e) => return Err(e),
    };
    if previous.is_none_or(|p| points > p) {
        crate::atomic_write(&path, points.to_string().as_bytes())?;
    }
    Ok(previous)
}

#[test]
fn records_are_content_difficulty_and_mode_specific_and_never_decrease() {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let chart = root.join("notes.chart");
    fs::write(&chart, "chart one").unwrap();
    let hard = Selection {
        part: Instrument::Lead,
        level: 2,
    };
    let k = key(root, hard, Mode::Standard).unwrap();
    assert_ne!(
        k,
        key(root, Selection { level: 3, ..hard }, Mode::Standard).unwrap()
    );
    assert_ne!(k, key(root, hard, Mode::Accuracy).unwrap());
    assert_ne!(
        k,
        key(
            root,
            Selection {
                part: Instrument::Bass,
                ..hard
            },
            Mode::Standard
        )
        .unwrap()
    );
    fs::write(chart, "chart two").unwrap();
    assert_ne!(k, key(root, hard, Mode::Standard).unwrap());
    assert_eq!(update(root, &k, 50).unwrap(), None);
    assert_eq!(update(root, &k, 40).unwrap(), Some(50));
    assert_eq!(update(root, &k, 80).unwrap(), Some(50));
    assert_eq!(update(root, &k, 80).unwrap(), Some(80));
}

pub fn screen(
    inputs: &mut Inputs,
    card: &ResultCard,
    key: &str,
    heading: &str,
    library: bool,
) -> Result<bool, String> {
    let record = if card.failed {
        "Rock meter depleted · no record saved".into()
    } else if !card.eligible {
        "Practice used · unranked".into()
    } else {
        match record_dir()
            .ok_or_else(|| io::Error::other("no user data directory"))
            .and_then(|root| update(&root, key, card.points))
        {
            Ok(None) => "First personal best · no previous score".into(),
            Ok(Some(p)) => format!(
                "{}   Previous best: {p} pts",
                if card.points > p {
                    "New personal best!"
                } else if card.points == p {
                    "Personal best tied"
                } else {
                    "Completed"
                }
            ),
            Err(e) => format!("Record not saved: {e}"),
        }
    };
    let mut redraw = true;
    loop {
        if redraw {
            let mut out = io::stdout().lock();
            write!(
                out,
                "\x1b[HFRETLINE / {}   {} · {heading}\x1b[K\n\x1b[K\nScore           {} pts\x1b[K\nNotes hit       {} / {} ({:.2}%)\x1b[K\nTiming accuracy {:.2}%\x1b[K\nBest combo      {}\x1b[K\n\x1b[K\n{record}\x1b[K\n\x1b[K\nGreen / Enter: Retry     Red / Esc: {}\x1b[K\x1b[J",
                if card.failed {
                    "SONG FAILED"
                } else {
                    "RESULTS"
                },
                card.mode.name(),
                card.points,
                card.hits,
                card.hits + card.misses,
                100. * card.hits as f64 / (card.hits + card.misses).max(1) as f64,
                card.timing,
                card.best,
                if library { "Back to library" } else { "Finish" }
            )
            .and_then(|()| out.flush())
            .map_err(|e| e.to_string())?;
            redraw = false;
        }
        let mut choice = None;
        let batch = inputs
            .events(true, |_, before, held, _| {
                let press = held.rising_edges(before);
                if press.contains(FretMask::RED) {
                    choice = Some(false);
                } else if press.contains(FretMask::GREEN) {
                    choice = Some(true);
                }
            })
            .map_err(|e| e.to_string())?;
        if inputs.quit || batch.keys.contains(&KeyCode::Esc) {
            return Ok(false);
        }
        if batch.keys.contains(&KeyCode::Enter) {
            return Ok(true);
        }
        if let Some(retry) = choice {
            return Ok(retry);
        }
        if batch.resized {
            redraw = true;
        } else {
            inputs.wait(None);
        }
    }
}

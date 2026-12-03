use crate::{DIFFICULTIES, Instrument, game::Mode, input::Inputs, instrument::Selection};
use crossterm::event::KeyCode;
use std::{
    fs,
    io::{self, Write},
    path::{Path, PathBuf},
    time::Duration,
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
pub fn key(dir: &Path, choice: Selection, mode: Mode) -> io::Result<String> {
    let chart = dir.join("notes.chart");
    let bytes = fs::read(if chart.is_file() {
        chart
    } else {
        dir.join("notes.mid")
    })?;
    let hash = bytes.iter().fold(0xcbf29ce484222325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x100000001b3)
    });
    let version = if mode == Mode::Standard { "v3" } else { "v1" };
    // Lead is the original record format; leave those filenames untouched.
    let prefix = match choice.part {
        Instrument::Lead => "",
        Instrument::Bass => "bass-",
        Instrument::Rhythm => "rhythm-",
        Instrument::Coop => "coop-",
    };
    let difficulty = DIFFICULTIES[choice.level];
    Ok(format!(
        "{version}-{hash:016x}-{prefix}{difficulty}-{}",
        mode.name()
    ))
}

fn record_dir() -> Option<PathBuf> {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local/share")))
        .map(|p| p.join("fretline/records"))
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
        let tmp = path.with_extension(format!("{}.tmp", std::process::id()));
        fs::write(&tmp, points.to_string())?;
        fs::rename(tmp, path)?;
    }
    Ok(previous)
}

#[test]
fn records_are_content_difficulty_and_mode_specific_and_never_decrease() {
    let root = std::env::temp_dir().join(format!(
        "fretline-pb-{}-{}",
        std::process::id(),
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos()
    ));
    fs::create_dir(&root).unwrap();
    let chart = root.join("notes.chart");
    fs::write(&chart, "chart one").unwrap();
    let hard = Selection {
        part: Instrument::Lead,
        level: 2,
    };
    let k = key(&root, hard, Mode::Standard).unwrap();
    assert_ne!(
        k,
        key(&root, Selection { level: 3, ..hard }, Mode::Standard).unwrap()
    );
    assert_ne!(k, key(&root, hard, Mode::Accuracy).unwrap());
    assert_ne!(
        k,
        key(
            &root,
            Selection {
                part: Instrument::Bass,
                ..hard
            },
            Mode::Standard
        )
        .unwrap()
    );
    fs::write(chart, "chart two").unwrap();
    assert_ne!(k, key(&root, hard, Mode::Standard).unwrap());
    assert_eq!(update(&root, &k, 50).unwrap(), None);
    assert_eq!(update(&root, &k, 40).unwrap(), Some(50));
    assert_eq!(update(&root, &k, 80).unwrap(), Some(50));
    assert_eq!(update(&root, &k, 80).unwrap(), Some(80));
    fs::remove_dir_all(root).unwrap();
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
    println!(
        "\x1b[2J\x1b[HFRETLINE / {}   {} · {heading}\n\nScore          {} pts\nNotes hit      {} / {} ({:.2}%)\nTiming accuracy {:.2}%\nBest combo     {}\n\n{record}\n\nGreen / Enter: Retry     Red / Esc: {}",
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
    );
    io::stdout().flush().map_err(|e| e.to_string())?;
    loop {
        let mut choice = None;
        let keys = inputs
            .events(true, |_, before, held, _| {
                if held & !before & 2 != 0 {
                    choice = Some(false);
                } else if held & !before & 1 != 0 {
                    choice = Some(true);
                }
            })
            .map_err(|e| e.to_string())?;
        if inputs.quit || keys.contains(&KeyCode::Esc) {
            return Ok(false);
        }
        if keys.contains(&KeyCode::Enter) {
            return Ok(true);
        }
        if let Some(retry) = choice {
            return Ok(retry);
        }
        std::thread::sleep(Duration::from_millis(20));
    }
}

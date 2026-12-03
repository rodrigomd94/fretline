use crate::Track;
use std::{collections::BTreeMap, fmt};

pub const DIFFICULTIES: [&str; 4] = ["Easy", "Medium", "Hard", "Expert"];

// Only instruments with playable notes belong in the finished chart.
pub type Parts = BTreeMap<Instrument, [Track; 4]>;

#[derive(Clone, Copy)]
pub struct Selection {
    pub part: Instrument,
    pub level: usize,
}

impl fmt::Display for Selection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} · {}", self.part, DIFFICULTIES[self.level])
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq, Ord, PartialOrd)]
pub enum Instrument {
    Lead,
    Bass,
    Rhythm,
    Coop,
}

impl fmt::Display for Instrument {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            Self::Lead => "Lead Guitar",
            Self::Bass => "Bass",
            Self::Rhythm => "Rhythm Guitar",
            Self::Coop => "Co-op Guitar",
        })
    }
}

impl Instrument {
    pub fn from_cli(s: &str) -> Option<Self> {
        match s.to_ascii_lowercase().as_str() {
            "lead" => Some(Self::Lead),
            "bass" => Some(Self::Bass),
            "rhythm" => Some(Self::Rhythm),
            "coop" | "co-op" => Some(Self::Coop),
            _ => None,
        }
    }

    pub fn from_midi(name: &[u8]) -> Option<Self> {
        [
            (&b"PART GUITAR"[..], Self::Lead),
            (b"T1 GEMS", Self::Lead),
            (b"PART BASS", Self::Bass),
            (b"PART RHYTHM", Self::Rhythm),
            (b"PART GUITAR COOP", Self::Coop),
        ]
        .into_iter()
        .find_map(|(s, part)| name.eq_ignore_ascii_case(s).then_some(part))
    }
}

pub fn chart_section(section: &str) -> Option<(Instrument, usize)> {
    let (i, suffix) = DIFFICULTIES
        .iter()
        .enumerate()
        .find_map(|(i, d)| section.strip_prefix(d).map(|suffix| (i, suffix)))?;
    let part = match suffix {
        "Single" => Instrument::Lead,
        "DoubleBass" => Instrument::Bass,
        "DoubleRhythm" => Instrument::Rhythm,
        "DoubleGuitar" => Instrument::Coop,
        _ => return None,
    };
    Some((part, i))
}

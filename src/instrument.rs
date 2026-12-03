use crate::chart::Track;
use std::{
    collections::BTreeMap,
    fmt,
    ops::{BitAnd, BitOr, BitOrAssign},
};

pub const DIFFICULTIES: [&str; 4] = ["Easy", "Medium", "Hard", "Expert"];

/// Number of distinct playable lane slots: 5 frets (0..5) + open (slot 5, bit 7).
pub const LANE_SLOTS: usize = 6;
pub const OPEN_LANE: usize = 7;
pub const OPEN_SLOT: usize = 5;

/// Map a chart lane (0..5 for G..O, 7 for open) into a compact 0..6 array slot.
#[inline]
pub const fn lane_slot(lane: usize) -> usize {
    if lane == OPEN_LANE { OPEN_SLOT } else { lane }
}

/// Bitmask representing held frets (bits 0..5) and/or an open note (bit 7).
#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
#[repr(transparent)]
pub struct FretMask(u8);

impl FretMask {
    pub const EMPTY: Self = Self(0);
    pub const GREEN: Self = Self(1 << 0);
    pub const RED: Self = Self(1 << 1);
    pub const YELLOW: Self = Self(1 << 2);
    pub const BLUE: Self = Self(1 << 3);
    pub const ORANGE: Self = Self(1 << 4);
    pub const OPEN: Self = Self(1 << OPEN_LANE);

    #[inline]
    pub const fn from_raw(bits: u8) -> Self {
        Self(bits)
    }

    #[cfg(test)]
    #[inline]
    pub const fn raw(self) -> u8 {
        self.0
    }

    #[inline]
    pub const fn lane(lane: usize) -> Self {
        Self(1 << lane)
    }

    #[inline]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }

    #[inline]
    pub const fn is_open(self) -> bool {
        self.0 & Self::OPEN.0 != 0
    }

    #[inline]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 != 0
    }

    #[inline]
    pub const fn contains_lane(self, lane: usize) -> bool {
        self.0 & (1 << lane) != 0
    }

    #[inline]
    pub const fn contains_lane_or_open(self, lane: usize) -> bool {
        self.0 & ((1 << lane) | Self::OPEN.0) != 0
    }

    #[inline]
    pub const fn rising_edges(self, before: Self) -> Self {
        Self(self.0 & !before.0)
    }

    #[inline]
    pub const fn is_single_gem(self) -> bool {
        self.0.is_power_of_two()
    }

    #[inline]
    pub const fn gem_count(self) -> u32 {
        self.0.count_ones()
    }

    #[inline]
    pub fn insert_lane(&mut self, lane: usize) {
        self.0 |= 1 << lane;
    }

    #[inline]
    pub fn remove_lane(&mut self, lane: usize) {
        self.0 &= !(1 << lane);
    }

    #[inline]
    pub fn toggle_lane(&mut self, lane: usize) {
        self.0 ^= 1 << lane;
    }

    /// Check whether `held` satisfies this note's fret mask:
    /// open notes require no frets held; single notes allow anchored lower frets;
    /// chords require an exact match.
    #[inline]
    pub const fn matches_held(self, held: Self) -> bool {
        match self.0 {
            128 => held.0 == 0,
            bit if bit.is_power_of_two() => held.0 & bit != 0 && held.0 < bit * 2,
            mask => mask == held.0,
        }
    }
}

impl BitOr for FretMask {
    type Output = Self;
    #[inline]
    fn bitor(self, rhs: Self) -> Self {
        Self(self.0 | rhs.0)
    }
}

impl BitOrAssign for FretMask {
    #[inline]
    fn bitor_assign(&mut self, rhs: Self) {
        self.0 |= rhs.0;
    }
}

impl BitAnd for FretMask {
    type Output = Self;
    #[inline]
    fn bitand(self, rhs: Self) -> Self {
        Self(self.0 & rhs.0)
    }
}

// Only instruments with playable notes belong in the finished chart.
pub type Parts = BTreeMap<Instrument, [Track; 4]>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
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
    pub const ALL: [Self; 4] = [Self::Lead, Self::Bass, Self::Rhythm, Self::Coop];

    pub const fn index(self) -> usize {
        match self {
            Self::Lead => 0,
            Self::Bass => 1,
            Self::Rhythm => 2,
            Self::Coop => 3,
        }
    }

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

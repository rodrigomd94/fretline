//! Unified `.chart`, `.mid`, and `song.ini` loading, scanning, and timeline conversion.
pub mod midi;

use crate::{
    game::{Kind, Note},
    instrument::{FretMask, Instrument, LANE_SLOTS, OPEN_LANE, OPEN_SLOT, Parts, lane_slot},
};
use std::{
    collections::BTreeMap,
    fs, io,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct StarPhrase {
    pub id: u64,
    pub is_last: bool,
}

#[derive(Default, Clone, Debug)]
pub struct Metadata {
    pub name: Option<String>,
    pub artist: Option<String>,
    pub preview_start_ms: Option<u64>,
}

impl Metadata {
    pub fn field(&mut self, key: &str, value: &str) {
        let value = value.trim_matches('"');
        if !value.is_empty() {
            if key.eq_ignore_ascii_case("name") {
                self.name = Some(value.into());
            } else if key.eq_ignore_ascii_case("artist") {
                self.artist = Some(value.into());
            } else if key.eq_ignore_ascii_case("preview_start_time")
                && let Ok(ms) = value.parse::<i64>()
                && ms >= 0
            {
                self.preview_start_ms = Some(ms as u64);
            }
        }
    }

    pub fn apply_ini(&mut self, text: &str) {
        for (section, key, value) in fields(text) {
            if section.eq_ignore_ascii_case("song") {
                self.field(key, value);
            }
        }
    }
}

// Both formats use [sections] and key = value; chart braces are not fields.
pub fn fields(text: &str) -> impl Iterator<Item = (&str, &str, &str)> {
    let mut section = "";
    text.trim_start_matches('\u{feff}')
        .lines()
        .filter_map(move |line| {
            let line = line.trim();
            if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
                section = header;
                return None;
            }
            let (key, value) = line.split_once('=')?;
            Some((section, key.trim(), value.trim()))
        })
}

/// 64-bit FNV-1a hash of raw chart bytes (matches persisted record keys).
pub fn content_hash(bytes: &[u8]) -> u64 {
    bytes.iter().fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
        (h ^ u64::from(*b)).wrapping_mul(0x0100_0000_01b3)
    })
}

// One lane mask per tick, so a chord is one hit for both inspection and display.
#[derive(Default)]
pub struct Gem {
    pub mask: FretMask,
    pub lengths: [u64; LANE_SLOTS],
    pub forced: bool,
    pub forced_hopo: Option<bool>,
    pub tap: bool,
    pub star: Option<StarPhrase>,
}

pub type Track = BTreeMap<u64, Gem>;

pub fn mark_star(track: &mut Track, start: u64, end: u64) {
    if start >= end {
        return;
    }
    let Some((&last, _)) = track.range(start..end).next_back() else {
        return;
    };
    for (&tick, gem) in track.range_mut(start..end) {
        gem.star = Some(StarPhrase {
            id: start,
            is_last: tick == last,
        });
    }
}

#[derive(Clone)]
pub struct Timing {
    pub resolution: u32,
    pub offset: f64,
    // Seconds per quarter note at each tempo change; always starts at tick 0.
    pub tempos: BTreeMap<u64, f64>,
}

#[derive(Clone, Copy, Debug)]
struct TempoSpan {
    tick: u64,
    seconds: f64,
    beats: f64,
    sec_per_beat: f64,
    sec_per_tick: f64,
}

/// Precomputed tempo map shared across an entire song timeline.
/// Eliminates per-note heap vectors while preserving exact tempo-aware sustain math.
#[derive(Clone, Debug)]
pub struct TempoMap {
    spans: Vec<TempoSpan>,
}

impl Default for TempoMap {
    fn default() -> Self {
        Self {
            spans: vec![TempoSpan {
                tick: 0,
                seconds: 0.0,
                beats: 0.0,
                sec_per_beat: 0.5, // 120 BPM fallback for synthetic unit tests
                sec_per_tick: 0.5 / 192.0,
            }],
        }
    }
}

impl TempoMap {
    pub fn from_timing(timing: &Timing) -> Self {
        let res = f64::from(timing.resolution);
        let mut spans = Vec::with_capacity(timing.tempos.len().max(1));
        let (mut prev_tick, mut seconds, mut prev_step) = (0_u64, timing.offset, 0.0);
        for (&tick, &sec_per_beat) in &timing.tempos {
            seconds += (tick - prev_tick) as f64 * prev_step;
            let sec_per_tick = sec_per_beat / res;
            spans.push(TempoSpan {
                tick,
                seconds,
                beats: tick as f64 / res,
                sec_per_beat,
                sec_per_tick,
            });
            prev_tick = tick;
            prev_step = sec_per_tick;
        }
        Self { spans }
    }

    #[inline]
    pub fn time_at_tick(&self, tick: u64) -> f64 {
        let i = self.spans.partition_point(|s| s.tick <= tick);
        let span = self.spans[i.saturating_sub(1)];
        span.seconds + (tick - span.tick) as f64 * span.sec_per_tick
    }

    #[inline]
    pub fn beats_at_time(&self, time: f64) -> f64 {
        let i = self.spans.partition_point(|s| s.seconds <= time);
        if i == 0 {
            let span = self.spans[0];
            return span.beats + (time - span.seconds) / span.sec_per_beat;
        }
        let span = self.spans[i - 1];
        span.beats + (time - span.seconds) / span.sec_per_beat
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Section {
    pub tick: u64,
    pub name: String,
}

#[derive(Clone, Debug, PartialEq)]
pub struct SongSection {
    pub name: String,
    pub start: f64,
    pub end: f64,
}

pub fn parse_section_label(raw: &str) -> Option<String> {
    let mut s = raw.trim().trim_matches('"').trim();
    if let Some(inner) = s.strip_prefix('[').and_then(|t| t.strip_suffix(']')) {
        s = inner.trim();
    }
    if let Some(rest) = s.strip_prefix("section ") {
        s = rest.trim();
        if let Some(prc) = s.strip_prefix("prc_") {
            s = prc.trim();
        }
    } else if let Some(rest) = s.strip_prefix("section_") {
        s = rest.trim();
    } else {
        s = s.strip_prefix("prc_")?.trim();
    }
    let cleaned = crate::clean_text(&s.replace('_', " "));
    let cleaned = cleaned.trim();
    if cleaned.is_empty() {
        return None;
    }
    let mut chars = cleaned.chars();
    let first = chars.next()?;
    if cleaned.chars().all(|c| !c.is_uppercase()) {
        let mut titled = first.to_uppercase().to_string();
        titled.push_str(chars.as_str());
        Some(titled)
    } else {
        Some(cleaned.to_owned())
    }
}

pub fn sections_timeline(
    tempo: &TempoMap,
    sections: &[Section],
    song_end: f64,
) -> Vec<SongSection> {
    let mut out = Vec::new();
    for (i, sec) in sections.iter().enumerate() {
        let start = tempo.time_at_tick(sec.tick).max(0.0);
        let end = sections
            .get(i + 1)
            .map_or(song_end, |next| tempo.time_at_tick(next.tick))
            .max(start);
        if end - start >= 0.5 {
            out.push(SongSection {
                name: sec.name.clone(),
                start,
                end,
            });
        }
    }
    out
}

pub struct Chart {
    pub meta: Metadata,
    pub tracks: Parts,
    pub timing: Timing,
    pub sections: Vec<Section>,
    pub hash: u64,
}

pub struct ChartScan {
    pub meta: Metadata,
    pub parts: Vec<(Instrument, Vec<usize>)>,
    pub hash: u64,
}

#[derive(Default)]
pub struct SongFiles {
    pub chart: Option<PathBuf>,
    pub mid: Option<PathBuf>,
    pub ini: Option<PathBuf>,
}

impl SongFiles {
    /// Discover chart/MIDI/INI files case-insensitively in one directory read.
    pub fn from_dir(dir: &Path) -> io::Result<Self> {
        let mut files = Self::default();
        for entry in fs::read_dir(dir)? {
            let entry = entry?;
            let path = entry.path();
            if (entry.file_type().is_ok_and(|t| t.is_file())
                || (entry.file_type().is_ok_and(|t| t.is_symlink()) && path.is_file()))
                && let Some(name) = entry.file_name().to_str()
            {
                files.consider(name, path);
            }
        }
        Ok(files)
    }

    pub fn consider(&mut self, name: &str, path: PathBuf) {
        if name.eq_ignore_ascii_case("notes.chart") {
            if self.chart.is_none() || name == "notes.chart" {
                self.chart = Some(path);
            }
        } else if name.eq_ignore_ascii_case("notes.mid") {
            if self.mid.is_none() || name == "notes.mid" {
                self.mid = Some(path);
            }
        } else if name.eq_ignore_ascii_case("song.ini")
            && (self.ini.is_none() || name == "song.ini")
        {
            self.ini = Some(path);
        }
    }

    pub fn has_any(&self) -> bool {
        self.chart.is_some() || self.mid.is_some() || self.ini.is_some()
    }

    pub fn chart_path(&self) -> Option<&Path> {
        self.chart.as_deref().or(self.mid.as_deref())
    }
}

/// Single-pass `.chart` parser: extracts metadata, timing, and all playable five-fret parts.
pub fn parse_chart_text(text: &str) -> Result<Chart, String> {
    let mut meta = Metadata::default();
    let mut resolution = None;
    let mut offset = 0.0;
    let mut bpm_changes = BTreeMap::from([(0_u64, 120_000_u32)]);
    let mut hits = Parts::new();
    let mut phrases = Vec::new();
    let mut sections: BTreeMap<u64, String> = BTreeMap::new();

    for (section, key, value) in fields(text) {
        match section {
            "Song" => {
                meta.field(key, value);
                if key == "Resolution" {
                    resolution = value.parse::<u32>().ok();
                } else if key == "Offset" {
                    offset = value
                        .parse::<f64>()
                        .ok()
                        .filter(|v| v.is_finite())
                        .ok_or("invalid chart offset")?;
                }
            }
            "SyncTrack" => {
                let mut words = value.split_whitespace();
                if words.next() == Some("B") {
                    let bpm = words
                        .next()
                        .and_then(|s| s.parse::<u32>().ok())
                        .filter(|n| *n > 0)
                        .ok_or("invalid chart tempo")?;
                    bpm_changes.insert(key.parse().map_err(|_| "invalid tempo tick")?, bpm);
                }
            }
            "Events" => {
                if let Ok(tick) = key.parse::<u64>()
                    && let Some(rest) = value.strip_prefix('E').map(str::trim)
                    && let Some(name) = parse_section_label(rest)
                {
                    sections.insert(tick, name);
                }
            }
            _ => {
                if let Some((part, i)) = crate::instrument::chart_section(section) {
                    let mut event = value.split_whitespace();
                    let ty = event.next();
                    if ty == Some("S")
                        && event.next() == Some("2")
                        && let Ok(t) = key.parse::<u64>()
                        && let Some(len) = event.next().and_then(|v| v.parse().ok())
                    {
                        phrases.push((part, i, t, t.saturating_add(len)));
                    } else if ty == Some("N")
                        && let Some(lane @ 0..=7) = event.next().and_then(|s| s.parse::<u8>().ok())
                        && let Ok(tick) = key.parse()
                        && let Some(length) = event.next().and_then(|s| s.parse().ok())
                    {
                        let gem = hits.entry(part).or_default()[i].entry(tick).or_default();
                        match lane {
                            5 => gem.forced = true,
                            6 => gem.tap = true,
                            7 => {
                                // Open notes are mutually exclusive with frets; normalize malformed charts.
                                gem.mask = FretMask::OPEN;
                                gem.lengths = [0; LANE_SLOTS];
                                gem.lengths[OPEN_SLOT] = length;
                            }
                            _ if !gem.mask.is_open() => {
                                gem.mask.insert_lane(usize::from(lane));
                                gem.lengths[usize::from(lane)] = length;
                            }
                            _ => {}
                        }
                    }
                }
            }
        }
    }

    let resolution = resolution
        .filter(|r| *r > 0)
        .ok_or("missing or invalid chart resolution")?;

    for track in hits.values_mut().flatten() {
        track.retain(|_, gem| !gem.mask.is_empty());
    }
    hits.retain(|_, levels| levels.iter().any(|t| !t.is_empty()));
    for (part, i, start, end) in phrases {
        if let Some(levels) = hits.get_mut(&part) {
            mark_star(&mut levels[i], start, end);
        }
    }

    Ok(Chart {
        meta,
        tracks: hits,
        timing: Timing {
            resolution,
            offset,
            tempos: bpm_changes
                .into_iter()
                .map(|(t, bpm)| (t, 60_000.0 / f64::from(bpm)))
                .collect(),
        },
        sections: sections
            .into_iter()
            .map(|(tick, name)| Section { tick, name })
            .collect(),
        hash: content_hash(text.as_bytes()),
    })
}

/// Lightweight `.chart` scan for library indexing: validates timing and finds non-empty
/// five-fret difficulties without allocating any `BTreeMap<u64, Gem>` structures.
fn scan_chart_text(text: &str) -> Result<ChartScan, String> {
    let mut meta = Metadata::default();
    let mut resolution = None;
    let mut playable = [[false; 4]; 4];
    let mut section = "";
    let mut active_part: Option<(usize, usize)> = None;

    for raw in text.trim_start_matches('\u{feff}').lines() {
        let line = raw.trim();
        if let Some(header) = line.strip_prefix('[').and_then(|s| s.strip_suffix(']')) {
            section = header;
            active_part = crate::instrument::chart_section(header).map(|(p, lvl)| (p.index(), lvl));
            continue;
        }
        // Fast path: once a difficulty section already has a playable note, skip the rest.
        if let Some((pi, lvl)) = active_part {
            if playable[pi][lvl] {
                continue;
            }
            let Some((key, value)) = line.split_once('=') else {
                continue;
            };
            let mut event = value.split_whitespace();
            if event.next() == Some("N")
                && let Some(lane @ (0..=4 | 7)) = event.next().and_then(|s| s.parse::<u8>().ok())
                && key.trim().parse::<u64>().is_ok()
                && event.next().and_then(|s| s.parse::<u64>().ok()).is_some()
            {
                let _ = lane;
                playable[pi][lvl] = true;
            }
            continue;
        }
        if section != "Song" && section != "SyncTrack" {
            continue;
        }
        let Some((key, value)) = line.split_once('=') else {
            continue;
        };
        let (key, value) = (key.trim(), value.trim());
        if section == "Song" {
            meta.field(key, value);
            if key == "Resolution" {
                resolution = value.parse::<u32>().ok();
            } else if key == "Offset" {
                value
                    .parse::<f64>()
                    .ok()
                    .filter(|v| v.is_finite())
                    .ok_or("invalid chart offset")?;
            }
        } else {
            let mut words = value.split_whitespace();
            if words.next() == Some("B") {
                words
                    .next()
                    .and_then(|s| s.parse::<u32>().ok())
                    .filter(|n| *n > 0)
                    .ok_or("invalid chart tempo")?;
                key.parse::<u64>().map_err(|_| "invalid tempo tick")?;
            }
        }
    }

    resolution
        .filter(|r| *r > 0)
        .ok_or("missing or invalid chart resolution")?;

    let parts = playable_parts_list(&playable);
    Ok(ChartScan {
        meta,
        parts,
        hash: content_hash(text.as_bytes()),
    })
}

pub(crate) fn playable_parts_list(playable: &[[bool; 4]; 4]) -> Vec<(Instrument, Vec<usize>)> {
    Instrument::ALL
        .into_iter()
        .filter_map(|part| {
            let lvls: Vec<usize> = (0..4).filter(|&i| playable[part.index()][i]).collect();
            (!lvls.is_empty()).then_some((part, lvls))
        })
        .collect()
}

pub fn load_chart(dir: &Path) -> Result<Chart, String> {
    let files = SongFiles::from_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    load_chart_from_files(&files)
}

pub fn load_chart_from_files(files: &SongFiles) -> Result<Chart, String> {
    if let Some(path) = &files.chart {
        let text = fs::read_to_string(path).map_err(|e| format!("notes.chart: {e}"))?;
        parse_chart_text(&text)
    } else if let Some(path) = &files.mid {
        let bytes = fs::read(path).map_err(|e| format!("notes.mid: {e}"))?;
        midi::parse(&bytes)
    } else {
        Err("no notes.chart or notes.mid found in song folder".into())
    }
}

pub fn scan_chart_from_files(files: &SongFiles) -> Result<ChartScan, String> {
    if let Some(path) = &files.chart {
        let text = fs::read_to_string(path).map_err(|e| format!("notes.chart: {e}"))?;
        scan_chart_text(&text)
    } else if let Some(path) = &files.mid {
        let bytes = fs::read(path).map_err(|e| format!("notes.mid: {e}"))?;
        let parts = midi::scan(&bytes)?;
        Ok(ChartScan {
            meta: Metadata::default(),
            parts,
            hash: content_hash(&bytes),
        })
    } else {
        Err("missing chart".into())
    }
}

pub fn apply_song_ini(dir: &Path, meta: &mut Metadata) -> Result<(), String> {
    let files = SongFiles::from_dir(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    if let Some(ini) = &files.ini {
        let text = fs::read_to_string(ini).map_err(|e| format!("{}: {e}", ini.display()))?;
        meta.apply_ini(&text);
    }
    Ok(())
}

pub fn timeline(timing: &Timing, track: &Track) -> (TempoMap, Vec<Note>) {
    let resolution = timing.resolution;
    let tempo = TempoMap::from_timing(timing);
    let mut previous = None;
    let mut latest = f64::NEG_INFINITY;
    let notes = track
        .iter()
        .map(|(&tick, gem)| {
            let at = tempo.time_at_tick(tick);
            let natural = gem.mask.is_single_gem()
                && previous.is_some_and(|(prev, mask)| {
                    gem.mask != mask && tick - prev <= u64::from(resolution) / 3
                });
            previous = Some((tick, gem.mask));
            let kind = if gem.tap {
                Kind::Tap
            } else if gem.forced_hopo.unwrap_or(gem.forced ^ natural) {
                Kind::Hopo
            } else {
                Kind::Strum
            };
            let mut note = Note {
                at,
                mask: gem.mask,
                kind,
                star: gem.star,
                visible_until: at,
                ..Default::default()
            };
            for lane in [0, 1, 2, 3, 4, OPEN_LANE] {
                let len = gem.lengths[lane_slot(lane)];
                if len > 0 {
                    let end = tempo.time_at_tick(tick.saturating_add(len));
                    note.set_end(lane, end);
                    latest = latest.max(end);
                }
            }
            latest = latest.max(at);
            note.visible_until = latest;
            note
        })
        .collect();
    (tempo, notes)
}

pub fn calibrated_timeline(
    mut timing: Timing,
    track: &Track,
) -> Result<(TempoMap, Vec<Note>), String> {
    timing.offset += f64::from(crate::calibrate::offset_ms()?) / 1000.0;
    Ok(timeline(&timing, track))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn counts_chords_once_and_keeps_only_playable_parts_and_levels() {
        let text = "\u{feff}[Song]\r\n{\r\n Name = \"Example\"\r\n Resolution = 192\r\n}\r\n\
             [ExpertSingle]\n0 = N 1 0\n0 = N 4 0\n10 = N 5 0\n12 = N 6 0\n\
             20 = N 7 100\n0 = S 2 10\n[HardDoubleBass]\n0 = N 0 0\n\
             [ExpertDoubleBass]\n10 = N 6 0\n[MediumDoubleRhythm]\n3 = N 2 9\n\
             [EasyDoubleGuitar]\n0 = N 0 0\n[ExpertDrums]\n0 = N 3 0";
        let chart = parse_chart_text(text).unwrap();
        assert_eq!(chart.meta.name.as_deref(), Some("Example"));
        assert_eq!(
            chart.tracks[&Instrument::Lead].each_ref().map(Track::len),
            [0, 0, 0, 2]
        );
        assert_eq!(
            chart.tracks[&Instrument::Bass].each_ref().map(Track::len),
            [0, 0, 1, 0]
        );
        assert_eq!(chart.tracks[&Instrument::Bass][2][&0].star, None);
        assert_eq!(chart.tracks[&Instrument::Rhythm][1][&3].lengths[2], 9);
        assert_eq!(chart.tracks[&Instrument::Coop][0].len(), 1);

        // Verify lightweight scan matches full parse exactly.
        let scan = scan_chart_text(text).unwrap();
        assert_eq!(scan.meta.name, chart.meta.name);
        assert_eq!(scan.hash, chart.hash);
        assert_eq!(
            scan.parts,
            vec![
                (Instrument::Lead, vec![3]),
                (Instrument::Bass, vec![2]),
                (Instrument::Rhythm, vec![1]),
                (Instrument::Coop, vec![0]),
            ]
        );
    }

    #[test]
    fn open_note_normalizes_conflicting_frets_at_same_tick() {
        let text = "[Song]\nResolution = 192\n[ExpertSingle]\n0 = N 0 50\n0 = N 7 100\n0 = N 2 10";
        let chart = parse_chart_text(text).unwrap();
        let gem = &chart.tracks[&Instrument::Lead][3][&0];
        assert_eq!(gem.mask, FretMask::OPEN);
        assert_eq!(gem.lengths[OPEN_SLOT], 100);
        assert_eq!(gem.lengths[0], 0);
    }

    #[test]
    fn tempo_changes_preserve_elapsed_time_and_offset() {
        let chart =
            "[Song]\nResolution = 192\nOffset = 0.25\n[SyncTrack]\n0 = B 120000\n192 = B 60000";
        let chart = format!(
            "{chart}\n[ExpertSingle]\n0 = N 0 384\n0 = N 1 0\n64 = N 2 0\n128 = N 5 0\n128 = N 1 0\n192 = N 6 0\n192 = N 0 0\n384 = N 7 0"
        );
        let parsed = parse_chart_text(&chart).unwrap();
        let (_, notes) = timeline(&parsed.timing, &parsed.tracks[&Instrument::Lead][3]);
        assert_eq!(notes[0].end_for_lane(0), Some(1.75));
        assert_eq!(notes[0].at, 0.25);
        assert_eq!(notes[3].at, 0.75);
        assert_eq!(
            (notes[1].kind, notes[2].kind, notes[3].kind),
            (Kind::Hopo, Kind::Strum, Kind::Tap)
        );
    }

    #[test]
    fn case_insensitive_song_file_discovery() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(
            dir.path().join("Notes.CHART"),
            "[Song]\nResolution = 192\n[ExpertSingle]\n0 = N 0 0\n",
        )
        .unwrap();
        fs::write(dir.path().join("Song.INI"), "[Song]\nname = Upper\n").unwrap();
        let mut chart = load_chart(dir.path()).unwrap();
        apply_song_ini(dir.path(), &mut chart.meta).unwrap();
        assert_eq!(chart.meta.name.as_deref(), Some("Upper"));
        assert_eq!(chart.tracks[&Instrument::Lead][3].len(), 1);
    }

    #[test]
    fn parses_chart_event_sections_into_timed_ranges() {
        let text = "[Song]\nResolution = 192\n[SyncTrack]\n0 = B 120000\n\
            [Events]\n0 = E \"section Intro\"\n384 = E \"section prc_chorus_1\"\n768 = E \"section Guitar Solo\"\n\
            [ExpertSingle]\n0 = N 0 0\n960 = N 1 0\n";
        let chart = parse_chart_text(text).unwrap();
        assert_eq!(chart.sections.len(), 3);
        let (tempo, notes) = timeline(&chart.timing, &chart.tracks[&Instrument::Lead][3]);
        let sections =
            sections_timeline(&tempo, &chart.sections, notes.last().unwrap().visible_until);
        assert_eq!(sections.len(), 3);
        assert_eq!(sections[0].name, "Intro");
        assert_eq!(sections[0].start, 0.0);
        assert_eq!(sections[0].end, 1.0);
        assert_eq!(sections[1].name, "Chorus 1");
        assert_eq!(sections[1].start, 1.0);
        assert_eq!(sections[1].end, 2.0);
        assert_eq!(sections[2].name, "Guitar Solo");
        assert_eq!(sections[2].start, 2.0);
        assert_eq!(sections[2].end, 2.5);
    }
}

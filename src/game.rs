use crate::{
    chart::{StarPhrase, TempoMap},
    instrument::{FretMask, LANE_SLOTS, OPEN_LANE, lane_slot},
};

const WINDOW: f64 = 0.10;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Standard,
    Accuracy,
}

impl Mode {
    pub const fn name(self) -> &'static str {
        match self {
            Self::Standard => "Standard",
            Self::Accuracy => "Accuracy",
        }
    }
}

#[derive(Clone, Copy, Default, PartialEq, Eq, Debug)]
pub enum Kind {
    #[default]
    Strum,
    Hopo,
    Tap,
}

/// Compact inline note representation (zero per-note heap allocations).
#[derive(Clone, Copy, Default)]
pub struct Note {
    pub at: f64,
    pub mask: FretMask,
    pub sustain_mask: FretMask,
    pub kind: Kind,
    pub ends: [f64; LANE_SLOTS],
    pub star: Option<StarPhrase>,
    // Monotonic bound for finding visible tails without scanning the whole song.
    pub visible_until: f64,
}

impl Note {
    #[inline]
    pub fn set_end(&mut self, lane: usize, end: f64) {
        self.sustain_mask.insert_lane(lane);
        self.ends[lane_slot(lane)] = end;
    }

    #[inline]
    pub fn end_for_lane(&self, lane: usize) -> Option<f64> {
        self.sustain_mask
            .contains_lane(lane)
            .then(|| self.ends[lane_slot(lane)])
    }

    #[inline]
    pub fn clamp_ends(&mut self, max_end: f64) {
        for lane in [0, 1, 2, 3, 4, OPEN_LANE] {
            if self.sustain_mask.contains_lane(lane) {
                let slot = lane_slot(lane);
                self.ends[slot] = self.ends[slot].min(max_end);
            }
        }
        self.visible_until = self.visible_until.min(max_end);
    }

    pub fn sustains(&self) -> impl Iterator<Item = (usize, f64)> + '_ {
        [0, 1, 2, 3, 4, OPEN_LANE]
            .into_iter()
            .filter_map(|lane| self.end_for_lane(lane).map(|end| (lane, end)))
    }
}

fn sustain_ticks(tempo: &TempoMap, note_at: f64, start_beats: f64, time: f64) -> u64 {
    if time <= note_at {
        return 0;
    }
    let beats = (tempo.beats_at_time(time) - start_beats).max(0.0);
    (beats * 25.0 + 1e-8).floor() as u64
}

struct Hold {
    note: usize,
    lane: usize,
    note_at: f64,
    start_beats: f64,
    end: f64,
    credited: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Judgment {
    Hit(i32), // signed timing error in milliseconds
    OutsideWindow(i32),
    Miss,
    WrongFrets(FretMask), // held mask at strum time (not at display time)
    ExtraStrum,
    Dropped,
}

#[derive(Clone, Copy)]
pub struct Pulse {
    pub judgment: Judgment,
    pub lanes: FretMask,
    pub at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FretFlash {
    pub hit: bool,
    pub bright: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EffectKind {
    Perfect, // ON TIME hit (|error| <= 25 ms)
    Hit,
    Miss,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct LaneEffect {
    pub kind: EffectKind,
    pub age_ms: u16,
    pub open: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum MultEventKind {
    Up,
    Down,
    Milestone(usize),
}

#[derive(Clone, Copy)]
struct MultEvent {
    kind: MultEventKind,
    at: f64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RockChange {
    Up,
    Down,
}

#[derive(Default)]
pub struct Game {
    pub practice: bool,
    pub mode: Mode,
    pub tempo: TempoMap,
    pub rock: RockMeter,
    pub power: StarPower,
    pub fail_enabled: bool,
    next: usize,
    pub hits: usize,
    pub perfect_hits: usize,
    pub early_hits: usize,
    pub late_hits: usize,
    pub misses: usize,
    pub streak: usize,
    pub best_combo: usize,
    pub score: u64,
    timing_points: u64,
    last: Option<Pulse>,
    fret_pulses: [Option<Pulse>; 5],
    mult_event: Option<MultEvent>,
    active: Vec<Hold>,
    pub completed: usize,
    pub dropped: usize,
    auto_strum_until: Option<f64>,
    held: FretMask,
    last_expired: Option<usize>,
    pub strums: StrumStats,
    pub stem_muted: bool,
    miss_events: u64,
    wrong_strum_events: u64,
    pub hit_offsets_ms: Vec<i16>,
    pub note_results: Vec<(f64, bool)>,
}

pub struct RockMeter {
    value: u8,
    last_change: Option<(RockChange, f64)>,
}

#[derive(Default)]
pub struct StarPower {
    bank: f64,
    until: Option<f64>,
    now: f64,
    broken: std::collections::BTreeSet<u64>,
    collected_at: Option<f64>,
    whammy: u8,
    whammy_at: Option<f64>,
}

impl StarPower {
    const SECONDS_FULL: f64 = 16.;

    pub fn intact(&self, id: u64) -> bool {
        !self.broken.contains(&id)
    }

    pub fn collect_progress(&self, now: f64) -> Option<f64> {
        let progress = (now - self.collected_at?) / 0.45;
        (0.0..1.0).contains(&progress).then_some(progress)
    }

    pub fn percent(&self) -> u8 {
        (self.energy() * 100.).floor() as u8
    }

    fn energy(&self) -> f64 {
        self.until.map_or(self.bank, |end| {
            ((end - self.now) / Self::SECONDS_FULL).clamp(0., 1.)
        })
    }

    pub const fn active(&self) -> bool {
        self.until.is_some()
    }

    pub fn ready(&self) -> bool {
        !self.active() && self.bank >= 0.5
    }

    fn gain(&mut self, amount: f64) {
        if let Some(end) = &mut self.until {
            *end = (*end + amount * Self::SECONDS_FULL).min(self.now + Self::SECONDS_FULL);
        } else {
            self.bank = (self.bank + amount).min(1.);
        }
    }
}

impl Default for RockMeter {
    fn default() -> Self {
        Self {
            value: 50,
            last_change: None,
        }
    }
}

impl RockMeter {
    pub const fn percent(&self) -> u8 {
        self.value
    }

    fn hit_at(&mut self, at: f64) {
        self.value = (self.value + 2).min(100);
        self.last_change = Some((RockChange::Up, at));
    }

    fn miss_at(&mut self, at: f64) {
        self.value = self.value.saturating_sub(5);
        self.last_change = Some((RockChange::Down, at));
    }

    /// Recent direction and age (ms) when the rock meter just rose or dropped.
    pub fn change(&self, now: f64) -> Option<(RockChange, u16)> {
        let (kind, at) = self.last_change?;
        let age = now - at;
        (0.0..0.22)
            .contains(&age)
            .then_some((kind, (age * 1000.0) as u16))
    }
}

#[derive(Default, Clone, Copy)]
pub struct StrumStats {
    pub early: usize,
    pub late: usize,
    pub wrong: usize,
    pub extra: usize,
}

impl std::fmt::Display for StrumStats {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "Strums: {} early / {} late / {} wrong frets / {} extra",
            self.early, self.late, self.wrong, self.extra
        )
    }
}

impl Game {
    pub fn new(mode: Mode, tempo: TempoMap) -> Self {
        Self {
            mode,
            tempo,
            ..Default::default()
        }
    }

    pub fn activate(&mut self, now: f64) {
        if self.mode == Mode::Standard && !self.failed() && self.power.ready() {
            self.power.now = now;
            self.power.until = Some(now + self.power.bank * StarPower::SECONDS_FULL);
            self.power.bank = 0.;
            self.mult_event = Some(MultEvent {
                kind: MultEventKind::Up,
                at: now,
            });
        }
    }

    pub fn whammy(&mut self, notes: &[Note], now: f64, depth: u8) {
        if self.mode != Mode::Standard {
            return;
        }
        if depth.abs_diff(self.power.whammy) < 3 {
            return;
        }
        self.power.whammy = depth;
        let eligible = self.active.iter().any(|h| {
            notes
                .get(h.note)
                .and_then(|n| n.star)
                .is_some_and(|p| self.power.intact(p.id))
                && now >= h.note_at
                && now < h.end
        });
        let previous = self.power.whammy_at.replace(now);
        if eligible && let Some(prev) = previous {
            let elapsed = now - prev;
            if (0.0..=0.25).contains(&elapsed) {
                self.power.gain(elapsed * 0.04);
            }
        }
    }

    pub const fn failed(&self) -> bool {
        self.fail_enabled && !self.practice && self.rock.percent() == 0
    }

    pub fn timing_percent(&self) -> f64 {
        self.timing_points as f64 / (self.hits + self.misses).max(1) as f64 / 10.
    }

    pub fn note_accuracy(&self) -> Option<f64> {
        let total = self.hits + self.misses;
        (total > 0).then(|| self.hits as f64 * 100.0 / total as f64)
    }

    /// Recent multiplier tier-up, combo-break, or 50-note milestone event for HUD effects.
    pub fn mult_event(&self, now: f64) -> Option<(MultEventKind, u16)> {
        let ev = self.mult_event?;
        let window = match ev.kind {
            MultEventKind::Milestone(_) => 0.70,
            MultEventKind::Up | MultEventKind::Down => 0.36,
        };
        let age = now - ev.at;
        (0.0..window)
            .contains(&age)
            .then_some((ev.kind, (age * 1000.0) as u16))
    }

    pub fn holding(&self, note: usize, lane: usize) -> bool {
        self.active.iter().any(|h| h.note == note && h.lane == lane)
    }

    pub fn is_holding_lane(&self, lane: usize) -> bool {
        self.active
            .iter()
            .any(|h| h.lane == lane || h.lane == OPEN_LANE)
    }

    pub fn is_holding_any(&self) -> bool {
        !self.active.is_empty()
    }

    pub fn dead_tail(&self, note: usize, lane: usize) -> bool {
        note < self.next && !self.holding(note, lane)
    }

    pub fn multiplier(&self) -> u64 {
        (1 + (self.streak / 10).min(3) as u64) * if self.power.active() { 2 } else { 1 }
    }

    pub fn pulse(&self, now: f64) -> Option<Pulse> {
        self.last.filter(|p| (0.0..0.48).contains(&(now - p.at)))
    }

    fn signal(&mut self, at: f64, lanes: FretMask, judgment: Judgment) {
        let pulse = Some(Pulse {
            at,
            lanes,
            judgment,
        });
        self.last = pulse;
        for (lane, p) in self.fret_pulses.iter_mut().enumerate() {
            if lanes.contains_lane_or_open(lane) {
                *p = pulse;
            }
        }
    }

    pub fn fret_flash(&self, lane: usize, now: f64) -> Option<FretFlash> {
        let p = self.fret_pulses[lane]?;
        let age = now - p.at;
        (0.0..0.16).contains(&age).then_some(FretFlash {
            hit: matches!(p.judgment, Judgment::Hit(_)),
            bright: age < 0.065,
        })
    }

    /// Rich per-lane hit/miss animation state for Braille flames, shockwaves, and shatter.
    pub fn lane_effect(&self, lane: usize, now: f64) -> Option<LaneEffect> {
        let p = self.fret_pulses[lane]?;
        let age = now - p.at;
        if !(0.0..0.19).contains(&age) {
            return None;
        }
        let kind = match p.judgment {
            Judgment::Hit(ms) if ms.abs() <= 25 => EffectKind::Perfect,
            Judgment::Hit(_) => EffectKind::Hit,
            _ => EffectKind::Miss,
        };
        Some(LaneEffect {
            kind,
            age_ms: (age * 1000.0) as u16,
            open: p.lanes.is_open(),
        })
    }

    pub const fn miss_events(&self) -> u64 {
        self.miss_events
    }

    pub const fn wrong_strum_events(&self) -> u64 {
        self.wrong_strum_events
    }

    /// Brief age in ms of a recent mistake (0..100 ms) for subtle highway recoil, red rail tint, and hit-line trough.
    pub fn miss_age_ms(&self, now: f64) -> Option<u16> {
        let p = self.last?;
        if matches!(p.judgment, Judgment::Hit(_)) {
            return None;
        }
        let age = now - p.at;
        (0.0..0.10).contains(&age).then_some((age * 1000.0) as u16)
    }

    fn advance_holds(&mut self, now: f64) {
        if let Some(end) = self.power.until
            && now >= end
        {
            self.score_holds(end);
            self.power.until = None;
        }
        self.power.now = now;
        self.score_holds(now);
    }

    fn score_holds(&mut self, now: f64) {
        let multiplier = self.multiplier();
        let tempo = &self.tempo;
        let standard = self.mode == Mode::Standard;
        self.active.retain_mut(|h| {
            if standard {
                let ticks = sustain_ticks(tempo, h.note_at, h.start_beats, now.min(h.end));
                self.score += ticks.saturating_sub(h.credited) * multiplier;
                h.credited = h.credited.max(ticks);
            }
            if h.end <= now {
                self.completed += 1;
                false
            } else {
                true
            }
        });
    }

    pub fn advance(&mut self, notes: &[Note], now: f64) {
        if self.failed() {
            return;
        }
        while let Some(n) = notes.get(self.next) {
            if now <= n.at + WINDOW {
                break;
            }
            self.advance_holds(n.at + WINDOW);
            self.last_expired = Some(self.next);
            self.next += 1;
            self.misses += 1;
            self.note_results.push((n.at, false));
            if let Some(phrase) = n.star {
                self.power.broken.insert(phrase.id);
            }
            if self.streak >= 10 {
                self.mult_event = Some(MultEvent {
                    kind: MultEventKind::Down,
                    at: n.at + WINDOW,
                });
            }
            self.streak = 0;
            self.stem_muted = true;
            self.miss_events += 1;
            self.rock.miss_at(n.at + WINDOW);
            self.signal(n.at + WINDOW, n.mask, Judgment::Miss);
            if self.failed() {
                return;
            }
        }
        self.advance_holds(now);
        // Restore stem audio once all charted notes and active sustains finish (song outro).
        if self.next >= notes.len() && self.active.is_empty() {
            self.stem_muted = false;
        }
    }

    // Resuming after a menu may release a sustain, but isn't a playable attack.
    pub fn sync_frets(&mut self, now: f64, held: FretMask) {
        self.held = held;
        let mut dropped = FretMask::EMPTY;
        self.active.retain(|h| {
            let lane = h.lane;
            let keep = if lane == OPEN_LANE {
                held.is_empty()
            } else {
                held.contains_lane(lane)
            };
            if !keep {
                self.dropped += 1;
                dropped.insert_lane(lane);
            }
            keep
        });
        if !dropped.is_empty() {
            self.stem_muted = true;
            self.signal(now, dropped, Judgment::Dropped);
        }
    }

    pub fn input(&mut self, notes: &[Note], now: f64, held: FretMask, strum: bool) {
        self.advance(notes, now);
        if self.failed() {
            return;
        }
        let before = self.held;
        self.sync_frets(now, held);
        if let Some(n) = notes.get(self.next)
            && now >= n.at - WINDOW
            && n.mask.matches_held(held)
            && (strum
                || (!n.mask.matches_held(before)
                    && (n.kind == Kind::Tap || (n.kind == Kind::Hopo && self.streak > 0))))
        {
            let prev_mult = self.multiplier();
            self.last_expired = None;
            self.next += 1;
            self.hits += 1;
            self.stem_muted = false;
            self.rock.hit_at(now);
            self.streak += 1;
            self.best_combo = self.best_combo.max(self.streak);
            if self.streak.is_multiple_of(50) {
                self.mult_event = Some(MultEvent {
                    kind: MultEventKind::Milestone(self.streak),
                    at: now,
                });
            } else if self.multiplier() > prev_mult {
                self.mult_event = Some(MultEvent {
                    kind: MultEventKind::Up,
                    at: now,
                });
            }
            let precision = (1000. * (1. - (now - n.at).abs() / WINDOW))
                .clamp(0., 1000.)
                .round() as u64;
            self.timing_points += precision;
            self.score += match self.mode {
                Mode::Standard => 50 * u64::from(n.mask.gem_count()) * self.multiplier(),
                Mode::Accuracy => precision,
            };
            if self.mode == Mode::Standard
                && let Some(StarPhrase { id, is_last: true }) = n.star
                && self.power.intact(id)
            {
                self.power.gain(0.25);
                self.power.collected_at = Some(now);
            }
            let err_ms = ((now - n.at) * 1000.).round() as i32;
            self.hit_offsets_ms.push(err_ms.clamp(-100, 100) as i16);
            self.note_results.push((n.at, true));
            if err_ms.abs() <= 25 {
                self.perfect_hits += 1;
            } else if err_ms < 0 {
                self.early_hits += 1;
            } else {
                self.late_hits += 1;
            }
            self.signal(now, n.mask, Judgment::Hit(err_ms));
            self.auto_strum_until = (!strum).then_some(n.at + WINDOW);
            if !n.sustain_mask.is_empty() {
                let start_beats = self.tempo.beats_at_time(n.at);
                let note_idx = self.next - 1;
                for (lane, end) in n.sustains() {
                    self.active.push(Hold {
                        note: note_idx,
                        lane,
                        note_at: n.at,
                        start_beats,
                        end,
                        credited: sustain_ticks(&self.tempo, n.at, start_beats, now.min(end)),
                    });
                }
            }
            return;
        }
        if !strum || self.auto_strum_until.take().is_some_and(|end| now <= end) {
            return;
        }
        if let Some(n) = notes.get(self.next).filter(|n| now >= n.at - WINDOW) {
            self.strums.wrong += 1;
            self.signal(now, n.mask, Judgment::WrongFrets(held));
        } else if let Some(n) = notes
            .get(self.next)
            .into_iter()
            .chain(self.last_expired.and_then(|i| notes.get(i)))
            .filter(|n| (now - n.at).abs() <= 2.0 * WINDOW)
            .min_by(|a, b| (now - a.at).abs().total_cmp(&(now - b.at).abs()))
        {
            // Diagnostic only. Don't credit a hit or consume the next note.
            let ms = ((now - n.at) * 1000.).round() as i32;
            if ms < 0 {
                self.strums.early += 1;
            } else {
                self.strums.late += 1;
            }
            self.signal(now, n.mask, Judgment::OutsideWindow(ms));
        } else {
            self.strums.extra += 1;
            self.signal(now, held, Judgment::ExtraStrum);
        }
        if self.streak >= 10 {
            self.mult_event = Some(MultEvent {
                kind: MultEventKind::Down,
                at: now,
            });
        }
        self.streak = 0;
        self.stem_muted = true;
        self.miss_events += 1;
        self.wrong_strum_events += 1;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn fm(bits: u8) -> FretMask {
        FretMask::from_raw(bits)
    }

    #[test]
    fn only_moving_whammy_on_held_star_sustain_charges() {
        let mut n = Note {
            mask: fm(1),
            star: Some(StarPhrase {
                id: 0,
                is_last: false,
            }),
            ..Default::default()
        };
        n.set_end(0, 2.);
        let notes = [n];
        let mut g = Game::default();
        g.input(&notes, 0., fm(1), true);
        g.whammy(&notes, 0.1, 50);
        g.whammy(&notes, 0.3, 90);
        let earned = g.power.bank;
        assert!(earned > 0.);
        g.whammy(&notes, 0.4, 90);
        assert_eq!(g.power.bank, earned);
        assert_eq!(g.score, 50);
        g.input(&notes, 0.5, fm(0), false);
        g.whammy(&notes, 0.51, 30);
        assert_eq!(g.power.bank, earned);
        assert_eq!(g.score, 75);
    }

    #[test]
    fn rock_meter_fails_only_when_enabled_and_recoverable_otherwise() {
        let notes: Vec<_> = (0..15)
            .map(|i| Note {
                at: i as f64,
                mask: fm(3),
                ..Default::default()
            })
            .collect();
        for (enabled, practice, should_fail) in [
            (true, false, true),
            (true, true, false),
            (false, false, false),
        ] {
            let mut g = Game {
                fail_enabled: enabled,
                practice,
                ..Default::default()
            };
            g.advance(&notes, 9.5);
            assert_eq!((g.rock.percent(), g.failed()), (0, should_fail));
            g.input(&notes, 10., fm(3), true);
            assert_eq!(g.rock.percent(), if should_fail { 0 } else { 2 });
            g.advance(&notes, f64::INFINITY);
            if should_fail {
                assert_eq!(g.misses, 10);
            }
        }
        let mut meter = RockMeter::default();
        for _ in 0..100 {
            meter.hit_at(1.0);
        }
        assert_eq!(meter.percent(), 100);
    }

    #[test]
    fn accuracy_counts_timing_not_chord_size_or_multiplier() {
        let notes = [
            Note {
                at: 1.,
                mask: fm(3),
                ..Default::default()
            },
            Note {
                at: 2.,
                mask: fm(1),
                ..Default::default()
            },
            Note {
                at: 3.,
                mask: fm(1),
                ..Default::default()
            },
        ];
        let mut g = Game {
            mode: Mode::Accuracy,
            ..Default::default()
        };
        g.input(&notes, 1., fm(3), true);
        g.input(&notes, 2.05, fm(1), true);
        g.advance(&notes, 4.);
        assert_eq!((g.score, g.timing_percent()), (1500, 50.));
    }

    #[test]
    fn preheld_frets_do_not_auto_hit_a_tap_but_can_be_strummed() {
        let notes = [Note {
            at: 1.,
            mask: fm(1),
            kind: Kind::Tap,
            ..Default::default()
        }];
        let mut g = Game::default();
        g.input(&notes, 0., fm(1), false);
        g.advance(&notes, 1.);
        assert_eq!(g.hits, 0);
        g.input(&notes, 1., fm(1), true);
        assert_eq!(g.hits, 1);
    }

    #[test]
    fn receptor_pulses_are_lane_specific_and_expire() {
        let mut game = Game::default();
        game.signal(2., fm(3), Judgment::Hit(0));
        game.signal(2.03, fm(4), Judgment::Miss);
        assert_eq!(
            game.fret_flash(0, 2.04),
            Some(FretFlash {
                hit: true,
                bright: true
            })
        );
        assert_eq!(
            game.fret_flash(1, 2.1),
            Some(FretFlash {
                hit: true,
                bright: false
            })
        );
        assert_eq!(
            game.fret_flash(2, 2.04),
            Some(FretFlash {
                hit: false,
                bright: true
            })
        );
        assert_eq!(game.fret_flash(0, 2.2), None);
    }

    #[test]
    fn score_rewards_chords_and_combo_without_counting_a_chord_twice() {
        let notes: Vec<_> = (1..=32)
            .map(|i| Note {
                at: i as f64,
                mask: fm(if i == 10 { 3 } else { 128 }),
                ..Default::default()
            })
            .collect();
        let mut g = Game::default();
        for (i, n) in notes[..30].iter().enumerate() {
            g.input(&notes, n.at, fm(if i == 9 { 3 } else { 0 }), true);
        }
        assert_eq!(
            (g.score, g.streak, g.best_combo, g.multiplier()),
            (9 * 50 + 200 + 9 * 100 + 10 * 150 + 200, 30, 30, 4)
        );
        let before = g.score;
        g.advance(&notes, 31.5);
        g.input(&notes, 32., fm(0), true);
        assert_eq!((g.score, g.streak, g.best_combo), (before + 50, 1, 30));
    }

    #[test]
    fn late_strum_after_note_expiry_is_not_an_unexplained_extra() {
        let mut game = Game::default();
        let notes = [Note {
            at: 1.,
            mask: fm(1),
            ..Default::default()
        }];
        game.advance(&notes, 1.11);
        game.input(&notes, 1.13, fm(1), true);
        assert_eq!(
            game.pulse(1.13).unwrap().judgment,
            Judgment::OutsideWindow(130)
        );
        assert_eq!(game.misses, 1);
    }

    #[test]
    fn distinguishes_early_from_extra_without_consuming_note() {
        let mut game = Game::default();
        let notes = [Note {
            at: 1.,
            mask: fm(1),
            ..Default::default()
        }];
        game.input(&notes, 0.5, fm(1), true);
        game.input(&notes, 0.85, fm(1), true);
        assert_eq!(
            game.pulse(0.85).unwrap().judgment,
            Judgment::OutsideWindow(-150)
        );
        game.input(&notes, 1., fm(1), true);
        assert_eq!(
            (game.hits, game.misses, game.strums.early, game.strums.extra),
            (1, 0, 1, 1)
        );
    }

    #[test]
    fn judges_chords_open_notes_and_unplayed_notes_once() {
        let notes = [(1., 5), (2., 128), (3., 2)].map(|(at, mask)| Note {
            at,
            mask: fm(mask),
            ..Note::default()
        });
        let mut g = Game::default();
        g.input(&notes, 0.7, fm(5), true);
        g.input(&notes, 1., fm(1), true);
        assert_eq!(g.pulse(1.).unwrap().judgment, Judgment::WrongFrets(fm(1)));
        g.input(&notes, 1.09, fm(5), true);
        g.input(&notes, 2., fm(0), true);
        g.advance(&notes, 4.);
        assert_eq!((g.hits, g.misses, g.streak), (2, 1, 0));
    }

    #[test]
    fn chain_and_sustain_follow_fret_changes() {
        let mut first = Note {
            at: 1.,
            mask: fm(1),
            ..Default::default()
        };
        first.set_end(0, 1.5);
        let notes = [
            first,
            Note {
                at: 1.3,
                mask: fm(2),
                kind: Kind::Hopo,
                ..Default::default()
            },
            Note {
                at: 2.,
                mask: fm(4),
                kind: Kind::Tap,
                ..Default::default()
            },
        ];
        let mut g = Game::default();
        g.input(&notes, 1., fm(1), true);
        g.input(&notes, 1.3, fm(3), false);
        g.input(&notes, 1.5, fm(0), false);
        assert_eq!((g.hits, g.completed, g.dropped), (2, 1, 0));
        let mut g = Game::default();
        g.input(&notes, 1., fm(1), true);
        g.input(&notes, 1.1, fm(0), false);
        g.input(&notes, 2., fm(4), false);
        assert_eq!((g.hits, g.misses, g.dropped), (2, 1, 1));
        let mut g = Game::default();
        g.input(&notes, 1.3, fm(2), false);
        assert_eq!(g.hits, 0);
    }

    #[test]
    fn held_points_are_live_tempo_aware_and_stop_on_release() {
        let text = "[Song]\nResolution = 96\n[SyncTrack]\n0 = B 120000\n96 = B 60000\n[ExpertSingle]\n0 = N 0 288";
        let chart = crate::chart::parse_chart_text(text).unwrap();
        let (tempo, notes) =
            crate::chart::timeline(&chart.timing, &chart.tracks[&crate::Instrument::Lead][3]);
        for (mode, expected) in [
            (Mode::Standard, [62, 75, 87, 100]),
            (Mode::Accuracy, [1000; 4]),
        ] {
            let mut g = Game {
                mode,
                tempo: tempo.clone(),
                ..Default::default()
            };
            g.input(&notes, 0., fm(1), true);
            for (t, score) in [0.25, 0.5, 1., 1.5].into_iter().zip(expected) {
                g.advance(&notes, t);
                g.advance(&notes, t);
                assert_eq!(g.score, score);
            }
            g.input(&notes, 1.5, fm(0), false);
            g.advance(&notes, 3.);
            assert_eq!((g.score, g.dropped, g.completed), (expected[3], 1, 0));
        }
        let mut g = Game {
            tempo,
            ..Default::default()
        };
        g.input(&notes, 0., fm(1), true);
        g.advance(&notes, f64::INFINITY);
        assert_eq!((g.score, g.completed), (125, 1));
    }

    #[test]
    fn stem_muting_tracks_misses_dropped_holds_hits_and_outro() {
        let mut hold = Note {
            at: 2.0,
            mask: fm(2),
            ..Default::default()
        };
        hold.set_end(1, 3.0);
        let notes = [
            Note {
                at: 1.0,
                mask: fm(1),
                ..Default::default()
            },
            hold,
            Note {
                at: 4.0,
                mask: fm(4),
                ..Default::default()
            },
        ];
        let mut g = Game::default();
        assert!(!g.stem_muted);
        // Miss note 0 -> stem mutes immediately.
        g.advance(&notes, 1.15);
        assert!(g.stem_muted);
        assert_eq!(g.miss_events(), 1);
        // Hitting note 1 restores stem audio.
        g.input(&notes, 2.0, fm(2), true);
        assert!(!g.stem_muted);
        // Dropping the held sustain mutes the tail.
        g.input(&notes, 2.3, fm(0), false);
        assert!(g.stem_muted);
        // Overstrum keeps muted and increments wrong_strum_events.
        g.input(&notes, 3.5, fm(1), true);
        assert!(g.stem_muted);
        assert_eq!(g.wrong_strum_events(), 1);
        // Missing final note and advancing into outro restores stem audio.
        g.advance(&notes, 4.15);
        assert!(!g.stem_muted);
    }
}

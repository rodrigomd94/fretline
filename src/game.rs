const WINDOW: f64 = 0.10;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Mode {
    #[default]
    Standard,
    Accuracy,
}
impl Mode {
    pub fn name(self) -> &'static str {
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

#[derive(Clone, Default)]
pub struct Note {
    pub at: f64,
    pub mask: u8,
    pub kind: Kind,
    pub ends: [Option<f64>; 8],
    // (audio time, elapsed beats, seconds per beat) at head and tempo changes.
    pub sustain_tempo: Vec<(f64, f64, f64)>,
    pub star: Option<(u64, bool)>,
    // Monotonic bound for finding visible tails without scanning the whole song.
    pub visible_until: f64,
}

impl Note {
    fn sustain_ticks(&self, time: f64) -> u64 {
        let i = self.sustain_tempo.partition_point(|s| s.0 <= time);
        if i == 0 {
            return 0;
        }
        let (at, beats, quarter) = self.sustain_tempo[i - 1];
        ((beats + (time - at) / quarter) * 25. + 1e-8).floor() as u64
    }
}

struct Hold {
    note: usize,
    lane: usize,
    end: f64,
    credited: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Judgment {
    Hit(i32), // signed timing error in milliseconds
    OutsideWindow(i32),
    Miss,
    WrongFrets(u8), // held mask at strum time (not at display time)
    ExtraStrum,
    Dropped,
}

#[derive(Clone, Copy)]
pub struct Pulse {
    pub judgment: Judgment,
    pub lanes: u8,
    pub at: f64,
}

#[derive(Default)]
pub struct Game {
    pub practice: bool,
    pub mode: Mode,
    pub rock: RockMeter,
    pub power: StarPower,
    pub fail_enabled: bool,
    next: usize,
    pub hits: usize,
    pub misses: usize,
    pub streak: usize,
    pub best_combo: usize,
    pub score: u64,
    timing_points: u64,
    last: Option<Pulse>,
    fret_pulses: [Option<Pulse>; 5],
    active: Vec<Hold>,
    pub completed: usize,
    pub dropped: usize,
    auto_strum_until: Option<f64>,
    held: u8,
    last_expired: Option<usize>,
    pub strums: StrumStats,
}

pub struct RockMeter(u8);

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
    pub fn active(&self) -> bool {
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
        Self(50)
    }
}
impl RockMeter {
    pub fn percent(&self) -> u8 {
        self.0
    }
    fn hit(&mut self) {
        self.0 = (self.0 + 2).min(100);
    }
    fn miss(&mut self) {
        self.0 = self.0.saturating_sub(5);
    }
}

#[derive(Default)]
pub struct StrumStats {
    early: usize,
    late: usize,
    wrong: usize,
    extra: usize,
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
    pub fn activate(&mut self, now: f64) {
        if self.mode == Mode::Standard && !self.failed() && self.power.ready() {
            self.power.now = now;
            self.power.until = Some(now + self.power.bank * StarPower::SECONDS_FULL);
            self.power.bank = 0.;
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
            notes[h.note]
                .star
                .is_some_and(|(id, _)| self.power.intact(id))
                && now >= notes[h.note].at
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
    pub fn failed(&self) -> bool {
        self.fail_enabled && !self.practice && self.rock.percent() == 0
    }
    pub fn timing_percent(&self) -> f64 {
        self.timing_points as f64 / (self.hits + self.misses).max(1) as f64 / 10.
    }
    pub fn holding(&self, note: usize, lane: usize) -> bool {
        self.active.iter().any(|h| h.note == note && h.lane == lane)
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

    fn signal(&mut self, at: f64, lanes: u8, judgment: Judgment) {
        let pulse = Some(Pulse {
            at,
            lanes,
            judgment,
        });
        self.last = pulse;
        for (lane, p) in self.fret_pulses.iter_mut().enumerate() {
            if (lanes & ((1 << lane) | 128)) != 0 {
                *p = pulse;
            }
        }
    }

    pub fn fret_flash(&self, lane: usize, now: f64) -> Option<(bool, bool)> {
        let p = self.fret_pulses[lane]?;
        let age = now - p.at;
        (0.0..0.16)
            .contains(&age)
            .then_some((matches!(p.judgment, Judgment::Hit(_)), age < 0.065))
    }

    fn advance_holds(&mut self, notes: &[Note], now: f64) {
        if let Some(end) = self.power.until
            && now >= end
        {
            self.score_holds(notes, end);
            self.power.until = None;
        }
        self.power.now = now;
        self.score_holds(notes, now);
    }
    fn score_holds(&mut self, notes: &[Note], now: f64) {
        let multiplier = self.multiplier();
        self.active.retain_mut(|h| {
            if self.mode == Mode::Standard {
                let ticks = notes[h.note].sustain_ticks(now.min(h.end));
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
            self.advance_holds(notes, n.at + WINDOW);
            self.last_expired = Some(self.next);
            self.next += 1;
            self.misses += 1;
            if let Some((id, _)) = n.star {
                self.power.broken.insert(id);
            }
            self.streak = 0;
            self.rock.miss();
            self.signal(n.at + WINDOW, n.mask, Judgment::Miss);
            if self.failed() {
                return;
            }
        }
        self.advance_holds(notes, now);
    }

    // Resuming after a menu may release a sustain, but isn't a playable attack.
    pub fn sync_frets(&mut self, now: f64, held: u8) {
        self.held = held;
        let mut dropped = 0;
        self.active.retain(|h| {
            let lane = h.lane;
            let keep = if lane == 7 {
                held == 0
            } else {
                held & (1 << lane) != 0
            };
            if !keep {
                self.dropped += 1;
                dropped |= 1 << lane;
            }
            keep
        });
        if dropped != 0 {
            self.signal(now, dropped, Judgment::Dropped);
        }
    }

    pub fn input(&mut self, notes: &[Note], now: f64, held: u8, strum: bool) {
        self.advance(notes, now);
        if self.failed() {
            return;
        }
        let before = self.held;
        self.sync_frets(now, held);
        if let Some(n) = notes.get(self.next)
            && now >= n.at - WINDOW
        {
            let matches = |held: u8| match n.mask {
                128 => held == 0,
                // Lower frets may stay anchored under a single higher fret.
                bit if bit.is_power_of_two() => held & bit != 0 && held < bit * 2,
                mask => mask == held,
            };
            if matches(held)
                && (strum
                    || (!matches(before)
                        && (n.kind == Kind::Tap || (n.kind == Kind::Hopo && self.streak > 0))))
            {
                self.last_expired = None;
                self.next += 1;
                self.hits += 1;
                self.rock.hit();
                self.streak += 1;
                self.best_combo = self.best_combo.max(self.streak);
                let precision = (1000. * (1. - (now - n.at).abs() / WINDOW))
                    .clamp(0., 1000.)
                    .round() as u64;
                self.timing_points += precision;
                self.score += match self.mode {
                    Mode::Standard => 50 * u64::from(n.mask.count_ones()) * self.multiplier(),
                    Mode::Accuracy => precision,
                };
                if self.mode == Mode::Standard
                    && let Some((id, true)) = n.star
                    && self.power.intact(id)
                {
                    self.power.gain(0.25);
                    self.power.collected_at = Some(now);
                }
                self.signal(
                    now,
                    n.mask,
                    Judgment::Hit(((now - n.at) * 1000.).round() as i32),
                );
                self.auto_strum_until = (!strum).then_some(n.at + WINDOW);
                self.active
                    .extend(n.ends.iter().enumerate().filter_map(|(lane, &end)| {
                        end.map(|e| Hold {
                            note: self.next - 1,
                            lane,
                            end: e,
                            credited: n.sustain_ticks(now.min(e)),
                        })
                    }));
                return;
            }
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
        self.streak = 0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_moving_whammy_on_held_star_sustain_charges() {
        let mut n = Note {
            mask: 1,
            star: Some((0, false)),
            ..Default::default()
        };
        n.ends[0] = Some(2.);
        let notes = [n];
        let mut g = Game::default();
        g.input(&notes, 0., 1, true);
        g.whammy(&notes, 0.1, 50);
        g.whammy(&notes, 0.3, 90);
        let earned = g.power.bank;
        assert!(earned > 0.);
        g.whammy(&notes, 0.4, 90);
        assert_eq!(g.power.bank, earned);
        g.input(&notes, 0.5, 0, false);
        g.whammy(&notes, 0.51, 30);
        assert_eq!(g.power.bank, earned);
        assert_eq!(g.score, 50);
    }

    #[test]
    fn rock_meter_fails_only_when_enabled_and_recoverable_otherwise() {
        let notes: Vec<_> = (0..15)
            .map(|i| Note {
                at: i as f64,
                mask: 3,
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
            g.input(&notes, 10., 3, true);
            assert_eq!(g.rock.percent(), if should_fail { 0 } else { 2 });
            g.advance(&notes, f64::INFINITY);
            if should_fail {
                assert_eq!(g.misses, 10);
            }
        }
        let mut meter = RockMeter::default();
        for _ in 0..100 {
            meter.hit();
        }
        assert_eq!(meter.percent(), 100);
    }

    #[test]
    fn accuracy_counts_timing_not_chord_size_or_multiplier() {
        let notes = [
            Note {
                at: 1.,
                mask: 3,
                ..Default::default()
            },
            Note {
                at: 2.,
                mask: 1,
                ..Default::default()
            },
            Note {
                at: 3.,
                mask: 1,
                ..Default::default()
            },
        ];
        let mut g = Game {
            mode: Mode::Accuracy,
            ..Default::default()
        };
        g.input(&notes, 1., 3, true);
        g.input(&notes, 2.05, 1, true);
        g.advance(&notes, 4.);
        assert_eq!((g.score, g.timing_percent()), (1500, 50.));
    }
    #[test]
    fn preheld_frets_do_not_auto_hit_a_tap_but_can_be_strummed() {
        let notes = [Note {
            at: 1.,
            mask: 1,
            kind: Kind::Tap,
            ..Default::default()
        }];
        let mut g = Game::default();
        g.input(&notes, 0., 1, false);
        g.advance(&notes, 1.);
        assert_eq!(g.hits, 0);
        g.input(&notes, 1., 1, true);
        assert_eq!(g.hits, 1);
    }
    #[test]
    fn receptor_pulses_are_lane_specific_and_expire() {
        let mut game = Game::default();
        game.signal(2., 3, Judgment::Hit(0));
        game.signal(2.03, 4, Judgment::Miss);
        assert_eq!(game.fret_flash(0, 2.04), Some((true, true)));
        assert_eq!(game.fret_flash(1, 2.1), Some((true, false)));
        assert_eq!(game.fret_flash(2, 2.04), Some((false, true)));
        assert_eq!(game.fret_flash(0, 2.2), None);
    }

    #[test]
    fn score_rewards_chords_and_combo_without_counting_a_chord_twice() {
        let notes: Vec<_> = (1..=32)
            .map(|i| Note {
                at: i as f64,
                mask: if i == 10 { 3 } else { 128 },
                ..Default::default()
            })
            .collect();
        let mut g = Game::default();
        for (i, n) in notes[..30].iter().enumerate() {
            g.input(&notes, n.at, if i == 9 { 3 } else { 0 }, true);
        }
        assert_eq!(
            (g.score, g.streak, g.best_combo, g.multiplier()),
            (9 * 50 + 200 + 9 * 100 + 10 * 150 + 200, 30, 30, 4)
        );
        let before = g.score;
        g.advance(&notes, 31.5);
        g.input(&notes, 32., 0, true);
        assert_eq!((g.score, g.streak, g.best_combo), (before + 50, 1, 30));
    }

    #[test]
    fn late_strum_after_note_expiry_is_not_an_unexplained_extra() {
        let mut game = Game::default();
        let notes = [Note {
            at: 1.,
            mask: 1,
            ..Default::default()
        }];
        game.advance(&notes, 1.11);
        game.input(&notes, 1.13, 1, true);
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
            mask: 1,
            ..Default::default()
        }];
        game.input(&notes, 0.5, 1, true);
        game.input(&notes, 0.85, 1, true);
        assert_eq!(
            game.pulse(0.85).unwrap().judgment,
            Judgment::OutsideWindow(-150)
        );
        game.input(&notes, 1., 1, true);
        assert_eq!(
            (game.hits, game.misses, game.strums.early, game.strums.extra),
            (1, 0, 1, 1)
        );
    }

    #[test]
    fn judges_chords_open_notes_and_unplayed_notes_once() {
        let notes = [(1., 5), (2., 128), (3., 2)].map(|(at, mask)| Note {
            at,
            mask,
            ..Note::default()
        });
        let mut g = Game::default();
        g.input(&notes, 0.7, 5, true);
        g.input(&notes, 1., 1, true);
        assert_eq!(g.pulse(1.).unwrap().judgment, Judgment::WrongFrets(1));
        g.input(&notes, 1.09, 5, true);
        g.input(&notes, 2., 0, true);
        g.advance(&notes, 4.);
        assert_eq!((g.hits, g.misses, g.streak), (2, 1, 0));
    }

    #[test]
    fn chain_and_sustain_follow_fret_changes() {
        let mut first = Note {
            at: 1.,
            mask: 1,
            ..Default::default()
        };
        first.ends[0] = Some(1.5);
        let notes = [
            first,
            Note {
                at: 1.3,
                mask: 2,
                kind: Kind::Hopo,
                ..Default::default()
            },
            Note {
                at: 2.,
                mask: 4,
                kind: Kind::Tap,
                ..Default::default()
            },
        ];
        let mut g = Game::default();
        g.input(&notes, 1., 1, true);
        g.input(&notes, 1.3, 3, false);
        g.input(&notes, 1.5, 0, false);
        assert_eq!((g.hits, g.completed, g.dropped), (2, 1, 0));
        let mut g = Game::default();
        g.input(&notes, 1., 1, true);
        g.input(&notes, 1.1, 0, false);
        g.input(&notes, 2., 4, false);
        assert_eq!((g.hits, g.misses, g.dropped), (2, 1, 1));
        let mut g = Game::default();
        g.input(&notes, 1.3, 2, false);
        assert_eq!(g.hits, 0);
    }
}

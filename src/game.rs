const WINDOW: f64 = 0.10;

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
    // Monotonic bound for finding visible tails without scanning the whole song.
    pub visible_until: f64,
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
    next: usize,
    pub hits: usize,
    pub misses: usize,
    pub streak: usize,
    pub best_combo: usize,
    pub score: u64,
    last: Option<Pulse>,
    active: Vec<(usize, usize, f64)>, // note index, lane, end
    pub completed: usize,
    pub dropped: usize,
    auto_strum_until: Option<f64>,
    held: u8,
    last_expired: Option<usize>,
    pub strums: StrumStats,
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
    pub fn holding(&self, note: usize, lane: usize) -> bool {
        self.active.iter().any(|&(i, l, _)| i == note && l == lane)
    }
    pub fn dead_tail(&self, note: usize, lane: usize) -> bool {
        note < self.next && !self.holding(note, lane)
    }

    pub fn multiplier(&self) -> u64 {
        1 + (self.streak / 10).min(3) as u64
    }

    pub fn pulse(&self, now: f64) -> Option<Pulse> {
        self.last.filter(|p| (0.0..0.48).contains(&(now - p.at)))
    }

    fn signal(&mut self, at: f64, lanes: u8, judgment: Judgment) {
        self.last = Some(Pulse {
            at,
            lanes,
            judgment,
        });
    }

    pub fn advance(&mut self, notes: &[Note], now: f64) {
        self.active.retain(|&(_, _, end)| {
            if end <= now {
                self.completed += 1;
                self.score += 25;
                false
            } else {
                true
            }
        });
        while let Some(n) = notes.get(self.next) {
            if now <= n.at + WINDOW {
                break;
            }
            self.last_expired = Some(self.next);
            self.next += 1;
            self.misses += 1;
            self.streak = 0;
            self.signal(n.at + WINDOW, n.mask, Judgment::Miss);
        }
    }

    pub fn input(&mut self, notes: &[Note], now: f64, held: u8, strum: bool) {
        self.advance(notes, now);
        let before = std::mem::replace(&mut self.held, held);
        let mut dropped = 0;
        self.active.retain(|&(_, lane, _)| {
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
                self.streak += 1;
                self.best_combo = self.best_combo.max(self.streak);
                self.score += 50 * u64::from(n.mask.count_ones()) * self.multiplier();
                self.signal(
                    now,
                    n.mask,
                    Judgment::Hit(((now - n.at) * 1000.).round() as i32),
                );
                self.auto_strum_until = (!strum).then_some(n.at + WINDOW);
                self.active.extend(
                    n.ends
                        .iter()
                        .enumerate()
                        .filter_map(|(lane, &end)| end.map(|e| (self.next - 1, lane, e))),
                );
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

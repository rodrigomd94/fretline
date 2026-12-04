//! Read named five-fret MIDI parts into chart ticks on one conductor timeline.
use super::{
    Chart, Metadata, Section, Timing, Track, content_hash, mark_star, parse_section_label,
    playable_parts_list,
};
use crate::instrument::{FretMask, Instrument, LANE_SLOTS, OPEN_LANE, OPEN_SLOT, Parts, lane_slot};
use midly::{Format, MetaMessage, MidiMessage, Smf, TrackEventKind};
use std::collections::BTreeMap;

fn lane(key: u8, enhanced: bool) -> Option<(usize, usize)> {
    if enhanced && matches!(key, 59 | 71 | 83 | 95) {
        return Some((((key - 59) / 12).into(), OPEN_LANE));
    }
    let rel = key.checked_sub(60)?;
    let (level, lane) = (rel / 12, rel % 12);
    (level < 4 && lane < 5).then_some((level.into(), lane.into()))
}

#[derive(Clone, Copy)]
enum Mark {
    Hopo,
    Strum,
    Tap,
    Open,
}

fn note_marker(key: u8) -> Option<(u8, Mark)> {
    if key == 104 {
        return Some((255, Mark::Tap));
    }
    let rel = key.checked_sub(60)?;
    if rel / 12 > 3 {
        return None;
    }
    Some((
        rel / 12,
        match rel % 12 {
            5 => Mark::Hopo,
            6 => Mark::Strum,
            _ => return None,
        },
    ))
}

struct Phrase {
    level: u8,
    mark: Mark,
    start: u64,
    last: u64,
}

impl Phrase {
    fn apply(self, tracks: &mut [Track; 4]) {
        for (i, track) in tracks.iter_mut().enumerate() {
            if self.level != 255 && i != usize::from(self.level) {
                continue;
            }
            for gem in track.range_mut(self.start..=self.last).map(|(_, g)| g) {
                match self.mark {
                    Mark::Hopo => gem.forced_hopo = Some(true),
                    Mark::Strum => gem.forced_hopo = Some(false),
                    Mark::Tap => gem.tap = true,
                    Mark::Open => {
                        let duration = *gem.lengths.iter().max().unwrap();
                        gem.mask = FretMask::OPEN;
                        gem.lengths = [0; LANE_SLOTS];
                        gem.lengths[OPEN_SLOT] = duration;
                    }
                }
            }
        }
    }
}

/// Small linear-search map for active MIDI notes/SysEx (polyphony is <= 8 entries).
fn insert_small<K: PartialEq>(list: &mut Vec<(K, u64)>, key: K, tick: u64) {
    if let Some((_, val)) = list.iter_mut().find(|(k, _)| *k == key) {
        *val = tick;
    } else {
        list.push((key, tick));
    }
}

fn remove_small<K: PartialEq>(list: &mut Vec<(K, u64)>, key: &K) -> Option<u64> {
    let pos = list.iter().position(|(k, _)| k == key)?;
    Some(list.swap_remove(pos).1)
}

fn parse_header(bytes: &[u8]) -> Result<(Smf<'_>, u32), String> {
    let smf = Smf::parse(bytes).map_err(|e| format!("invalid notes.mid: {e}"))?;
    if smf.header.format == Format::Sequential {
        return Err("sequential MIDI tracks are unsupported".into());
    }
    let midly::Timing::Metrical(ppq) = smf.header.timing else {
        return Err("SMPTE MIDI timing is unsupported".into());
    };
    let resolution = u32::from(ppq.as_int());
    if resolution == 0 {
        return Err("invalid MIDI resolution".into());
    }
    Ok((smf, resolution))
}

/// Lightweight MIDI scan for library browsing: validates header/tempos and checks
/// playable five-fret difficulties without constructing track `BTreeMap`s.
pub fn scan(bytes: &[u8]) -> Result<Vec<(Instrument, Vec<usize>)>, String> {
    let (smf, _) = parse_header(bytes)?;
    let mut playable = [[false; 4]; 4];
    for events in smf.tracks {
        let part = events.iter().find_map(|e| match e.kind {
            TrackEventKind::Meta(MetaMessage::TrackName(name)) => Instrument::from_midi(name),
            _ => None,
        });
        let enhanced = part.is_some()
            && events.iter().any(|e| {
                matches!(
                    e.kind,
                    TrackEventKind::Meta(MetaMessage::Text(
                        b"[ENHANCED_OPENS]" | b"ENHANCED_OPENS"
                    ))
                )
            });
        for e in events {
            match e.kind {
                TrackEventKind::Meta(MetaMessage::Tempo(us)) if us.as_int() == 0 => {
                    return Err("invalid zero MIDI tempo".into());
                }
                TrackEventKind::Midi {
                    message: MidiMessage::NoteOn { key, vel },
                    ..
                } if vel.as_int() != 0
                    && let Some(p) = part
                    && let Some((level, _)) = lane(key.as_int(), enhanced) =>
                {
                    playable[p.index()][level] = true;
                }
                _ => {}
            }
        }
    }
    Ok(playable_parts_list(&playable))
}

pub fn parse(bytes: &[u8]) -> Result<Chart, String> {
    let (smf, resolution) = parse_header(bytes)?;
    let mut parts = Parts::new();
    let mut tempos = BTreeMap::from([(0, 0.5)]);
    let mut sections = BTreeMap::<u64, String>::new();
    let mut sys_starts: Vec<((u8, u8), u64)> = Vec::new();
    let mut active: Vec<((u8, u8), u64)> = Vec::new();
    let mut phrases = Vec::new();
    let mut star = Vec::new();

    for events in smf.tracks {
        let part = events.iter().find_map(|e| match e.kind {
            TrackEventKind::Meta(MetaMessage::TrackName(name)) => Instrument::from_midi(name),
            _ => None,
        });
        let mut levels = part.map(|p| parts.entry(p).or_default());
        let enhanced = levels.is_some()
            && events.iter().any(|e| {
                matches!(
                    e.kind,
                    TrackEventKind::Meta(MetaMessage::Text(
                        b"[ENHANCED_OPENS]" | b"ENHANCED_OPENS"
                    ))
                )
            });
        phrases.clear();
        star.clear();
        sys_starts.clear();
        active.clear();
        let mut tick = 0u64;
        for e in events {
            tick += u64::from(e.delta.as_int());
            match e.kind {
                TrackEventKind::Meta(MetaMessage::Text(raw)) => {
                    if let Ok(text) = std::str::from_utf8(raw)
                        && let Some(name) = parse_section_label(text)
                    {
                        sections.insert(tick, name);
                    }
                }
                TrackEventKind::Meta(MetaMessage::Tempo(us)) => {
                    if us.as_int() == 0 {
                        return Err("invalid zero MIDI tempo".into());
                    }
                    tempos.insert(tick, f64::from(us.as_int()) / 1_000_000.);
                }
                TrackEventKind::SysEx(
                    [
                        0x50,
                        0x53,
                        0,
                        0,
                        level @ (0..=3 | 255),
                        code @ (1 | 4),
                        value @ (0 | 1),
                        0xf7,
                    ],
                ) if levels.is_some() => {
                    if *value == 1 {
                        insert_small(&mut sys_starts, (*level, *code), tick);
                    } else if let Some(start) = remove_small(&mut sys_starts, &(*level, *code)) {
                        // Phase Shift tap includes the end tick; open excludes it.
                        let (mark, last) = if *code == 4 {
                            (Mark::Tap, tick)
                        } else {
                            (Mark::Open, tick.saturating_sub(1).max(start))
                        };
                        phrases.push(Phrase {
                            level: *level,
                            mark,
                            start,
                            last,
                        });
                    }
                }
                TrackEventKind::Midi { channel, message }
                    if let Some(tracks) = levels.as_deref_mut() =>
                {
                    let ch = channel.as_int();
                    let (key, on) = match message {
                        MidiMessage::NoteOn { key, vel } => (key.as_int(), vel.as_int() != 0),
                        MidiMessage::NoteOff { key, .. } => (key.as_int(), false),
                        _ => continue,
                    };
                    if key == 116 {
                        if on {
                            insert_small(&mut active, (ch, key), tick);
                        } else if let Some(start) = remove_small(&mut active, &(ch, key)) {
                            star.push((start, tick));
                        }
                        continue;
                    }
                    if let Some((level, mark)) = note_marker(key) {
                        if on {
                            insert_small(&mut active, (ch, key), tick);
                        } else if let Some(start) = remove_small(&mut active, &(ch, key)) {
                            phrases.push(Phrase {
                                level,
                                mark,
                                start,
                                last: tick.saturating_sub(1).max(start),
                            });
                        }
                        continue;
                    }
                    let Some((level, lane)) = lane(key, enhanced) else {
                        continue;
                    };
                    if on {
                        tracks[level]
                            .entry(tick)
                            .or_default()
                            .mask
                            .insert_lane(lane);
                        insert_small(&mut active, (ch, key), tick);
                    } else if let Some(start) = remove_small(&mut active, &(ch, key)) {
                        let duration = tick - start;
                        // MIDI encodes short gems with nonzero lengths too.
                        if duration > u64::from(resolution) / 3
                            && let Some(gem) = tracks[level].get_mut(&start)
                        {
                            gem.lengths[lane_slot(lane)] = duration;
                        }
                    }
                }
                _ => {}
            }
        }
        // Markers may follow their gems at the same tick. Apply to completed
        // chords and tails, independently of the MIDI event ordering.
        let Some(tracks) = levels else { continue };
        for phrase in phrases.drain(..) {
            phrase.apply(tracks);
        }
        for &(start, end) in &star {
            for track in &mut *tracks {
                mark_star(track, start, end);
            }
        }
    }
    parts.retain(|_, levels| levels.iter().any(|t| !t.is_empty()));
    Ok(Chart {
        meta: Metadata::default(),
        tracks: parts,
        timing: Timing {
            resolution,
            offset: 0.,
            tempos,
        },
        sections: sections
            .into_iter()
            .map(|(tick, name)| Section { tick, name })
            .collect(),
        hash: content_hash(bytes),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::{StarPhrase, timeline};

    #[test]
    fn midi_116_is_an_exclusive_ended_phrase_not_a_gem() {
        let mut events = b"\x00\xff\x03\x0bPART GUITAR".to_vec();
        events.extend([
            0, 0x90, 116, 100, 0, 96, 100, 10, 96, 0, 0, 98, 100, 10, 98, 0, 0, 116, 0, 0, 97, 100,
            10, 97, 0, 0, 255, 47, 0,
        ]);
        let mut bytes = b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x00\x60MTrk".to_vec();
        bytes.extend((events.len() as u32).to_be_bytes());
        bytes.extend(events);
        let c = parse(&bytes).unwrap();
        assert_eq!(
            c.tracks[&Instrument::Lead][3]
                .values()
                .map(|g| g.star)
                .collect::<Vec<_>>(),
            [
                Some(StarPhrase {
                    id: 0,
                    is_last: false
                }),
                Some(StarPhrase {
                    id: 0,
                    is_last: true
                }),
                None
            ]
        );
        assert_eq!(scan(&bytes).unwrap(), vec![(Instrument::Lead, vec![3])]);
    }

    #[test]
    fn midi_modifiers_reach_the_playable_timeline() {
        use crate::game::Kind::*;
        let mut events = b"\x00\xff\x03\x0bPART GUITAR\x00\xff\x01\x10[ENHANCED_OPENS]".to_vec();
        // Force a normally strummed first note to HOPO and the next natural HOPO to strum.
        events.extend([
            0, 0x90, 96, 100, 0, 101, 100, 1, 101, 0, 0, 96, 0, 5, 97, 100, 0, 102, 100, 1, 97, 0,
            0, 102, 0,
        ]);
        // Enhanced direct open + CH global tap phrase.
        events.extend([10, 0x90, 95, 100, 0, 104, 100, 2, 95, 0, 0, 104, 0]);
        // PS open (Expert) and tap (all), including a sustained green note.
        events.extend([
            1, 0xf0, 8, 80, 83, 0, 0, 3, 1, 1, 247, 0, 0xf0, 8, 80, 83, 0, 0, 255, 4, 1, 247, 0,
            0x90, 96, 100, 0, 84, 100, 1, 0xf0, 8, 80, 83, 0, 0, 3, 1, 0, 247, 0, 0xf0, 8, 80, 83,
            0, 0, 255, 4, 0, 247, 0, 0x90, 97, 100, 64, 96, 0, 0, 97, 0, 0, 84, 0, 0, 255, 47, 0,
        ]);
        let mut bytes = b"MThd\x00\x00\x00\x06\x00\x00\x00\x01\x00\x60MTrk".to_vec();
        bytes.extend((events.len() as u32).to_be_bytes());
        bytes.extend(events);
        let c = parse(&bytes).unwrap();
        let (_, expert) = timeline(&c.timing, &c.tracks[&Instrument::Lead][3]);
        assert_eq!(
            expert
                .iter()
                .map(|n| (n.mask.raw(), n.kind))
                .collect::<Vec<_>>(),
            [(1, Hopo), (2, Strum), (128, Tap), (128, Tap), (2, Tap)]
        );
        assert!(expert[3].end_for_lane(OPEN_LANE).is_some() && expert[3].end_for_lane(0).is_none());
        let (_, hard) = timeline(&c.timing, &c.tracks[&Instrument::Lead][2]);
        assert_eq!((hard[0].mask.raw(), hard[0].kind), (1, Tap));
    }

    #[test]
    fn chord_and_tail_cross_conductor_tempo_change() {
        // 96 PPQ, 0.5 s per quarter until tick 96, then 1 s per quarter.
        let conductor = b"\x00\xff\x51\x03\x07\xa1\x20\x60\xff\x51\x03\x0f\x42\x40\x00\xff\x2f\x00";
        let guitar = b"\x00\xff\x03\x0bPART GUITAR\x30\x90\x60\x7f\x00\x62\x7f\x01\x62\x00\x81\x0f\x80\x60\x00\x00\x90\x54\x7f\x01\x54\x00\x00\xff\x2f\x00";
        let bass = b"\x00\xff\x03\x09PART BASS\x00\x90\x3c\x7f\x01\x3c\x00\x00\xff\x2f\x00";
        let mut bytes = b"MThd\x00\x00\x00\x06\x00\x01\x00\x03\x00\x60".to_vec();
        for track in [conductor.as_slice(), guitar, bass] {
            bytes.extend(b"MTrk");
            bytes.extend((track.len() as u32).to_be_bytes());
            bytes.extend(track);
        }
        let c = parse(&bytes).unwrap();
        let (_, expert) = timeline(&c.timing, &c.tracks[&Instrument::Lead][3]);
        assert_eq!(expert.len(), 1);
        assert_eq!(
            (
                expert[0].at,
                expert[0].mask.raw(),
                expert[0].end_for_lane(0),
                expert[0].end_for_lane(2)
            ),
            (0.25, 5, Some(1.5), None)
        );
        assert!(c.tracks[&Instrument::Lead][0].is_empty());
        assert_eq!(c.tracks[&Instrument::Bass][0].len(), 1);
        assert_eq!(c.tracks[&Instrument::Lead][2].len(), 1);
        let pos = bytes.windows(11).position(|s| s == b"PART GUITAR").unwrap();
        bytes[pos..pos + 11].copy_from_slice(b"PART RHYTHM");
        let c = parse(&bytes).unwrap();
        assert!(!c.tracks.contains_key(&Instrument::Lead));
        assert_eq!(c.tracks[&Instrument::Rhythm][3].len(), 1);
        assert_eq!(
            scan(&bytes).unwrap(),
            vec![
                (Instrument::Bass, vec![0]),
                (Instrument::Rhythm, vec![2, 3]),
            ]
        );
    }
}

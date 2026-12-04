//! Horizontal ASCII five-fret tablature exporter (`fretline tab`).
use crate::{
    DIFFICULTIES, Instrument,
    chart::{Chart, apply_song_ini, load_chart, timeline},
    clean_text,
    game::{Kind, Note},
    instrument::OPEN_LANE,
};
use std::{fmt::Write as _, path::Path};

const STAFF_COLS: usize = 64;
const COLS_PER_BEAT: usize = 4; // 16th-note grid

pub fn run(
    dir: &Path,
    part: Option<Instrument>,
    level: Option<&str>,
    range: Option<(f64, f64)>,
) -> Result<(), String> {
    let mut chart = load_chart(dir)?;
    apply_song_ini(dir, &mut chart.meta)?;
    let part = match part {
        Some(p) if chart.tracks.contains_key(&p) => p,
        Some(p) => {
            let names: Vec<_> = chart.tracks.keys().map(ToString::to_string).collect();
            return Err(format!("{p} unavailable. Available: {}", names.join(", ")));
        }
        None => *chart
            .tracks
            .keys()
            .next()
            .ok_or("no supported five-fret parts")?,
    };
    let levels = &chart.tracks[&part];
    let available: Vec<_> = (0..4).filter(|&i| !levels[i].is_empty()).collect();
    let diff = match level {
        Some(s) => available
            .iter()
            .copied()
            .find(|&i| DIFFICULTIES[i].eq_ignore_ascii_case(s))
            .ok_or_else(|| {
                let names: Vec<_> = available.iter().map(|&i| DIFFICULTIES[i]).collect();
                format!(
                    "{part} difficulty {s:?} unavailable. Available: {}",
                    names.join(", ")
                )
            })?,
        None => *available.last().ok_or("no difficulties available")?,
    };
    let (tempo, mut notes) = timeline(&chart.timing, &levels[diff]);
    if let Some((start, end)) = range {
        notes.retain(|n| (start..end).contains(&n.at));
        for n in &mut notes {
            n.clamp_ends(end);
        }
    }
    if notes.is_empty() {
        return Err("no notes in the selected track/range".into());
    }
    let out = render_tab(&chart, part, diff, &tempo, &notes);
    print!("{out}");
    Ok(())
}

pub fn render_tab(
    chart: &Chart,
    part: Instrument,
    diff: usize,
    tempo: &crate::chart::TempoMap,
    notes: &[Note],
) -> String {
    let mut out = String::new();
    let title = chart
        .meta
        .name
        .as_deref()
        .map(clean_text)
        .unwrap_or_else(|| "(unknown)".into());
    let artist = chart.meta.artist.as_deref().map(clean_text);
    if let Some(a) = artist {
        let _ = writeln!(out, "{a} — {title}");
    } else {
        let _ = writeln!(out, "{title}");
    }
    let _ = writeln!(
        out,
        "{part} ({}) · {} notes · Legend: x=strum  h=HOPO  t=tap  ==open  ~=hold  *=star\n",
        DIFFICULTIES[diff],
        notes.len()
    );

    let first_beat = tempo.beats_at_time(notes[0].at).floor().max(0.0);
    let last_time = notes
        .iter()
        .map(|n| n.visible_until)
        .fold(notes[0].at, f64::max);
    let last_beat = tempo.beats_at_time(last_time).ceil() + 1.0;
    let total_cols = (((last_beat - first_beat) * COLS_PER_BEAT as f64).ceil() as usize).max(1);

    // 5 fret rows (O top -> G bottom, matching guitar tab convention) + 1 star-phrase marker row.
    let mut rows = vec![vec!['-'; total_cols]; 5];
    let mut star_row = vec![' '; total_cols];
    for n in notes {
        let col = ((tempo.beats_at_time(n.at) - first_beat) * COLS_PER_BEAT as f64)
            .round()
            .max(0.0) as usize;
        let col = col.min(total_cols - 1);
        let ch = match n.kind {
            Kind::Strum => 'x',
            Kind::Hopo => 'h',
            Kind::Tap => 't',
        };
        if n.star.is_some() {
            star_row[col] = '*';
        }
        if n.mask.is_open() {
            for row in &mut rows {
                row[col] = '=';
            }
            if let Some(end) = n.end_for_lane(OPEN_LANE) {
                let end_col = ((tempo.beats_at_time(end) - first_beat) * COLS_PER_BEAT as f64)
                    .round()
                    .max(0.0) as usize;
                for cell in &mut rows[2][col + 1..end_col.min(total_cols)] {
                    if *cell == '-' {
                        *cell = '~';
                    }
                }
            }
        } else {
            for lane in 0..5 {
                let r = 4 - lane; // O=row 0, B=1, Y=2, R=3, G=4
                if n.mask.contains_lane(lane) {
                    rows[r][col] = ch;
                }
                if let Some(end) = n.end_for_lane(lane) {
                    let end_col = ((tempo.beats_at_time(end) - first_beat) * COLS_PER_BEAT as f64)
                        .round()
                        .max(0.0) as usize;
                    for cell in &mut rows[r][col + 1..end_col.min(total_cols)] {
                        if *cell == '-' {
                            *cell = '~';
                        }
                    }
                }
            }
        }
    }

    let labels = ['O', 'B', 'Y', 'R', 'G'];
    for start_col in (0..total_cols).step_by(STAFF_COLS) {
        let end_col = (start_col + STAFF_COLS).min(total_cols);
        let beat_here = first_beat + start_col as f64 / COLS_PER_BEAT as f64;
        // Approximate timestamp from first note at or after this staff start.
        let approx_sec = notes
            .iter()
            .find(|n| tempo.beats_at_time(n.at) >= beat_here - 0.01)
            .map_or(last_time, |n| n.at)
            .max(0.0);
        let mins = (approx_sec / 60.0).floor() as u64;
        let secs = approx_sec % 60.0;
        let _ = writeln!(out, "  [{mins}:{secs:04.1}]");
        if star_row[start_col..end_col].contains(&'*') {
            out.push_str("  ");
            for (offset, &c) in star_row[start_col..end_col].iter().enumerate() {
                if offset % (COLS_PER_BEAT * 4) == 0 {
                    out.push(' ');
                }
                out.push(c);
            }
            out.push('\n');
        }
        for (r, &label) in labels.iter().enumerate() {
            let _ = write!(out, "{label} ");
            for (offset, &c) in rows[r][start_col..end_col].iter().enumerate() {
                if offset % (COLS_PER_BEAT * 4) == 0 {
                    out.push('|');
                }
                out.push(c);
            }
            out.push_str("|\n");
        }
        out.push('\n');
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chart::parse_chart_text;

    #[test]
    fn renders_chords_hopos_opens_and_sustains_as_ascii_tab() {
        let text = "[Song]\nName = Riff\nArtist = Test\nResolution = 192\n\
            [ExpertSingle]\n0 = S 2 192\n0 = N 0 192\n0 = N 1 0\n\
            192 = N 2 0\n192 = N 5 0\n256 = N 7 0\n384 = N 4 0\n384 = N 6 0";
        let chart = parse_chart_text(text).unwrap();
        let (tempo, notes) = timeline(&chart.timing, &chart.tracks[&Instrument::Lead][3]);
        let tab = render_tab(&chart, Instrument::Lead, 3, &tempo, &notes);
        assert!(tab.contains("Test — Riff"));
        assert!(tab.contains("Lead Guitar (Expert) · 4 notes"));
        assert!(tab.contains('*')); // star phrase marker
        assert!(tab.contains("G |x~~~")); // green sustain
        assert!(tab.contains("R |x---")); // red chord head
        assert!(tab.contains('h')); // forced HOPO
        assert!(tab.contains('=')); // open note
        assert!(tab.contains('t')); // tap note
    }
}

use crate::{input::Inputs, playback::clock_reader};
use std::{
    fs, io,
    process::{Command, Stdio},
    time::Duration,
};

fn parse_offset(raw: &str) -> Result<i32, String> {
    raw.trim()
        .parse::<i32>()
        .ok()
        .filter(|ms| (-2000..=2000).contains(ms))
        .ok_or_else(|| "offset must be between -2000 and 2000 milliseconds".into())
}

pub fn saved_offset_ms() -> Result<i32, String> {
    let Some(dir) = crate::config_dir() else {
        return Ok(0);
    };
    match fs::read_to_string(dir.join("offset_ms")) {
        Ok(raw) => parse_offset(&raw),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(0),
        Err(e) => Err(format!("reading calibration: {e}")),
    }
}

pub fn offset_ms() -> Result<i32, String> {
    match std::env::var("FRETLINE_OFFSET_MS") {
        Ok(raw) => parse_offset(&raw),
        Err(std::env::VarError::NotPresent) => saved_offset_ms(),
        Err(_) => Err("invalid FRETLINE_OFFSET_MS".into()),
    }
}

// Click every 600 ms. Ignore two warm-up clicks, double taps, and taps too
// far from a beat to assign unambiguously.
#[derive(Default)]
struct Taps {
    errors: Vec<i32>,
    last: i32,
}

impl Taps {
    fn record(&mut self, time: f64) -> bool {
        let beat = (time / 0.6).round() as i32;
        let ms = ((time - f64::from(beat) * 0.6) * 1000.).round() as i32;
        if beat < 2 || beat <= self.last || ms.abs() > 240 {
            return false;
        }
        self.last = beat;
        self.errors.push(ms);
        true
    }

    fn estimate(&self) -> Option<i32> {
        let mut v = self.errors.clone();
        if v.len() < 8 {
            return None;
        }
        v.sort_unstable();
        let n = v.len();
        let median = (v[(n - 1) / 2] + v[n / 2]) / 2;
        (v.iter().filter(|&&ms| (ms - median).abs() <= 65).count() * 4 >= 3 * n).then_some(median)
    }
}

pub fn run() -> Result<(), String> {
    let mut inputs = Inputs::connect().map_err(|e| e.to_string())?;
    println!("{}", with_inputs(&mut inputs)?);
    Ok(())
}

pub fn with_inputs(inputs: &mut Inputs) -> Result<String, String> {
    eprintln!("Tap Space or strum on each audible click. Listen for two beats first. Esc cancels.");
    // Use the same player and clock as a song, not the process launch time.
    // 22050 Hz halves aevalsrc CPU cost on low-power ARM boards without affecting timing.
    let mut child = Command::new("ffplay")
        .args([
            "-hide_banner",
            "-loglevel",
            "warning",
            "-stats",
            "-nodisp",
            "-vn",
            "-sn",
            "-filter_threads",
            "1",
            "-autoexit",
            "-sync",
            "audio",
            "-f",
            "lavfi",
            "-i",
            "aevalsrc=0.20*sin(2*PI*1000*t)*exp(-180*mod(t\\,0.6)):s=22050:d=12",
        ])
        .env("LC_ALL", "C")
        .stdin(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("ffplay: {e}"))?;
    let (clock, reader) = clock_reader(child.stderr.take().unwrap(), 0., 1.);
    let mut taps = Taps::default();
    let mut cancelled = false;
    let result = (|| -> io::Result<()> {
        let mut seen_at = None;
        loop {
            let (sample, closed) = clock.wait_newer(seen_at, Duration::from_millis(5));
            if let Some(c) = sample {
                seen_at = Some(c.at);
            }
            if closed {
                break;
            }
            let batch = inputs.events(false, |when, _, _, strum| {
                if strum.is_some()
                    && let Some(c) = sample
                    && c.at.elapsed() < Duration::from_millis(100)
                    && taps.record(c.song_time_at(when))
                {
                    eprint!("\r{} taps recorded  ", taps.errors.len());
                }
            })?;
            cancelled = inputs.quit || batch.pause_pressed;
            if cancelled {
                break;
            }
        }
        Ok(())
    })();
    if result.is_err() || cancelled {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    let diag = reader
        .join()
        .map_err(|_| "click clock stopped")?
        .map_err(|e| e.to_string())?;
    eprintln!();
    result.map_err(|e| e.to_string())?;
    if cancelled {
        return Ok("Calibration cancelled. Previous offset kept.".into());
    }
    if !status.success() {
        return Err(format!("click playback failed: {diag}"));
    }
    let ms = taps.estimate().ok_or(
        "Not enough consistent taps; calibration unchanged. Run again and tap to the sound.",
    )?;
    let dir = crate::config_dir().ok_or("missing config directory")?;
    crate::atomic_write(&dir.join("offset_ms"), format!("{ms}\n").as_bytes())
        .map_err(|e| e.to_string())?;
    Ok(format!(
        "Saved {ms:+} ms from {} taps. FRETLINE_OFFSET_MS overrides this value.",
        taps.errors.len()
    ))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn estimates_signed_delay_without_double_counting() {
        for ms in [-60, 45] {
            let mut taps = Taps::default();
            for beat in 0..12 {
                let t = f64::from(beat) * 0.6 + f64::from(ms) / 1000.;
                taps.record(t);
                taps.record(t + 0.01);
            }
            assert_eq!(taps.errors.len(), 10);
            assert_eq!(taps.estimate(), Some(ms));
        }
    }
}

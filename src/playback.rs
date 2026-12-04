//! Single `ffplay` subprocess lifecycle, latest-sample audio clock, and paced frame loop.
use std::{
    io::{self, BufRead, BufReader, BufWriter, IsTerminal, Write},
    process::{ChildStderr, Command, Stdio},
    sync::{Arc, Condvar, Mutex},
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use crossterm::{
    cursor::{Hide, Show},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen},
};

use crate::{
    Instrument,
    audio::SongAudio,
    mixer::{LiveMixer, MixerControl},
};

#[derive(Clone, Copy, Debug)]
pub struct ClockAnchor {
    pub song_secs: f64,
    pub at: Instant,
    pub speed: f64,
}

impl ClockAnchor {
    #[inline]
    pub fn song_time_at(self, when: Instant) -> f64 {
        let delta = when.saturating_duration_since(self.at).as_secs_f64()
            - self.at.saturating_duration_since(when).as_secs_f64();
        self.song_secs + delta * self.speed
    }
}

#[derive(Default)]
struct ClockState {
    latest: Option<ClockAnchor>,
    closed: bool,
}

/// Lock-light single-slot audio clock shared between the `ffplay` reader thread and game loop.
/// Eliminates per-sample channel allocations and stale-sample drain loops.
#[derive(Clone)]
pub struct AudioClock {
    inner: Arc<(Mutex<ClockState>, Condvar)>,
}

impl AudioClock {
    pub(crate) fn new() -> Self {
        Self {
            inner: Arc::new((Mutex::new(ClockState::default()), Condvar::new())),
        }
    }

    pub(crate) fn update(&self, anchor: ClockAnchor) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut state) = lock.lock() {
            state.latest = Some(anchor);
            cvar.notify_all();
        }
    }

    pub(crate) fn close(&self) {
        let (lock, cvar) = &*self.inner;
        if let Ok(mut state) = lock.lock() {
            state.closed = true;
            cvar.notify_all();
        }
    }

    pub fn snapshot(&self) -> (Option<ClockAnchor>, bool) {
        let (lock, _) = &*self.inner;
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        (state.latest, state.closed)
    }

    /// Wait until a sample newer than `seen_at` arrives, the stream closes, or `timeout` elapses.
    pub fn wait_newer(
        &self,
        seen_at: Option<Instant>,
        timeout: Duration,
    ) -> (Option<ClockAnchor>, bool) {
        let (lock, cvar) = &*self.inner;
        let state = lock.lock().unwrap_or_else(|e| e.into_inner());
        let (state, _) = cvar
            .wait_timeout_while(state, timeout, |s| {
                !s.closed && s.latest.map(|a| a.at) == seen_at
            })
            .unwrap_or_else(|e| e.into_inner());
        (state.latest, state.closed)
    }
}

pub fn audio_clock_line(record: &str) -> Option<f64> {
    let mut fields = record.split_whitespace();
    let time = fields.next()?.parse::<f64>().ok()?;
    (fields.next()? == "M-A:" && time.is_finite()).then_some(time)
}

pub fn clock_reader(
    pipe: ChildStderr,
    offset: f64,
    speed: f64,
) -> (AudioClock, JoinHandle<io::Result<String>>) {
    let clock = AudioClock::new();
    let writer = clock.clone();
    let reader = thread::spawn(move || {
        let mut stderr = BufReader::new(pipe);
        let mut diagnostic = String::new();
        let mut record = Vec::with_capacity(256);
        let res = (|| -> io::Result<String> {
            loop {
                record.clear();
                if stderr.read_until(b'\r', &mut record)? == 0 {
                    break;
                }
                for line in String::from_utf8_lossy(&record).lines() {
                    if let Some(now) = audio_clock_line(line) {
                        writer.update(ClockAnchor {
                            song_secs: now * speed + offset,
                            at: Instant::now(),
                            speed,
                        });
                    } else if !line.contains("aq=") && !line.trim().is_empty() {
                        diagnostic = line.trim().to_owned();
                    }
                }
            }
            Ok(diagnostic)
        })();
        writer.close();
        res
    });
    (clock, reader)
}

pub enum Stop {
    Finished,
    Failed,
    Paused(f64),
    Quit,
}

/// RAII guard for direct CLI playback (`play` / `preview`): enters alternate screen
/// and hides the cursor so direct runs don't flicker or pollute scrollback.
pub struct DirectScreen {
    active: bool,
}

impl DirectScreen {
    pub fn enter() -> io::Result<Self> {
        let active = io::stdout().is_terminal();
        if active {
            execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        }
        Ok(Self { active })
    }
}

impl Drop for DirectScreen {
    fn drop(&mut self) {
        if self.active {
            let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
        }
    }
}

/// Hides the cursor while gameplay renders (restored on drop).
struct CursorHide(bool);
impl CursorHide {
    fn new() -> Self {
        let tty = io::stdout().is_terminal();
        if tty {
            let _ = execute!(io::stdout(), Hide);
        }
        Self(tty)
    }
}
impl Drop for CursorHide {
    fn drop(&mut self) {
        if self.0 {
            let _ = execute!(io::stdout(), Show);
        }
    }
}

pub enum PlaybackTick<'a, 'out> {
    Waiting,
    Frame {
        out: &'a mut BufWriter<io::StdoutLock<'out>>,
        clock: ClockAnchor,
        now: f64,
        mixer: &'a MixerControl,
    },
}

enum Backend {
    Native(LiveMixer),
    Ffplay {
        child: std::process::Child,
        reader: JoinHandle<io::Result<String>>,
    },
}

/// Own audio playback (native low-latency stem mixer for local gameplay, with transparent
/// `ffplay` fallback for remote streams / preview / headless runs), audio clock, and frame cadence.
pub fn playback(
    audio: &SongAudio,
    players: &[Instrument],
    start: f64,
    end: Option<f64>,
    speed: f64,
    mut on_tick: impl FnMut(PlaybackTick<'_, '_>) -> io::Result<Option<Stop>>,
) -> Result<Stop, String> {
    let speed = speed.clamp(0.5, 1.0);
    let fps = crate::settings::fps()?;
    let period = Duration::from_secs_f64(1. / f64::from(fps));
    let (backend, clock, control) = if !players.is_empty()
        && let Some(plan) = audio.stem_plan(players)
        && let Some(live) = LiveMixer::try_start(audio, &plan, start, end, speed)
    {
        let clock = live.clock.clone();
        let control = live.control.clone();
        (Backend::Native(live), clock, control)
    } else {
        let mut command = Command::new("ffplay");
        command.args([
            "-hide_banner",
            "-loglevel",
            "warning",
            "-stats",
            "-nodisp",
            "-vn",
            "-sn",
            "-autoexit",
            "-sync",
            "audio",
        ]);
        let offset = audio.input(&mut command, start, end, speed);
        let mut child = command
            .env("LC_ALL", "C")
            .stdin(Stdio::null())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("can't start ffplay (install FFmpeg with ffplay): {e}"))?;
        let (clock, reader) = clock_reader(child.stderr.take().unwrap(), offset, speed);
        (
            Backend::Ffplay { child, reader },
            clock,
            MixerControl::noop(),
        )
    };
    let _cursor = CursorHide::new();
    let mut drew = false;
    let mut stop = None;
    let display = (|| -> io::Result<()> {
        // 32 KiB buffer guarantees a single write() syscall per frame even on tall colored highways.
        let mut out = BufWriter::with_capacity(32 * 1024, io::stdout().lock());
        let mut current = loop {
            let (sample, closed) = clock.wait_newer(None, Duration::from_millis(20));
            if let Some(anchor) = sample {
                break anchor;
            }
            if closed {
                return Ok(());
            }
            stop = on_tick(PlaybackTick::Waiting)?;
            if stop.is_some() {
                return Ok(());
            }
        };
        loop {
            let (sample, closed) = clock.snapshot();
            if let Some(anchor) = sample {
                current = anchor;
            }
            if closed {
                return Ok(());
            }
            let tick = Instant::now();
            if tick.duration_since(current.at) > Duration::from_millis(100) {
                let (next, closed) = clock.wait_newer(Some(current.at), Duration::from_millis(20));
                if let Some(anchor) = next
                    && anchor.at != current.at
                {
                    current = anchor;
                    continue;
                }
                if closed {
                    return Ok(());
                }
                stop = on_tick(PlaybackTick::Waiting)?;
                if stop.is_some() {
                    return Ok(());
                }
                continue;
            }
            let now = current.song_time_at(tick);
            if !drew {
                write!(out, "\x1b[2J")?;
            }
            stop = on_tick(PlaybackTick::Frame {
                out: &mut out,
                clock: current,
                now,
                mixer: &control,
            })?;
            if stop.is_some() {
                return Ok(());
            }
            drew = true;
            let remaining = period.saturating_sub(tick.elapsed());
            if !remaining.is_zero() {
                thread::sleep(remaining);
            }
        }
    })();
    match backend {
        Backend::Native(live) => {
            let mixer_res = live.shutdown();
            display.map_err(|e| e.to_string())?;
            if let Some(stop) = stop {
                return Ok(stop);
            }
            mixer_res?;
            if !drew {
                return Err("audio mixer ended without usable playback".into());
            }
            Ok(Stop::Finished)
        }
        Backend::Ffplay { mut child, reader } => {
            if display.is_err() || stop.is_some() {
                let _ = child.kill();
            }
            let status = child.wait().map_err(|e| e.to_string())?;
            let diagnostic = reader
                .join()
                .map_err(|_| "audio-clock reader stopped")?
                .map_err(|e| e.to_string())?;
            display.map_err(|e| e.to_string())?;
            if let Some(stop) = stop {
                return Ok(stop);
            }
            if !status.success() || !drew {
                return Err(format!(
                    "ffplay ended without usable playback ({status}): {diagnostic}"
                ));
            }
            Ok(Stop::Finished)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_valid_ffplay_audio_clock_lines() {
        assert_eq!(audio_clock_line("  1.00 M-A:  0.000 fd=0"), Some(1.));
        assert_eq!(audio_clock_line("nan M-A: nan"), None);
        assert_eq!(audio_clock_line("  1.00 A-V:  0.000 fd=0"), None);
    }
}

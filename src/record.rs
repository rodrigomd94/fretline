//! Asciinema v2 `.cast` replay recorder and throttled OSC 0 terminal title bar.
use std::{
    fs::File,
    io::{self, BufWriter, IsTerminal, Write},
    path::Path,
    time::{Instant, SystemTime, UNIX_EPOCH},
};

use serde::Serialize;

#[derive(Serialize)]
struct CastHeader<'a> {
    version: u8,
    width: u16,
    height: u16,
    timestamp: u64,
    title: &'a str,
}

/// Streams rendered ANSI frames directly into a standard asciinema v2 `.cast` file.
pub struct CastRecorder {
    out: BufWriter<File>,
    started: Instant,
}

impl CastRecorder {
    pub fn open(path: &Path, width: u16, height: u16, title: &str) -> io::Result<Self> {
        let file = File::create(path)?;
        let mut out = BufWriter::with_capacity(16 * 1024, file);
        let timestamp = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_secs());
        let header = CastHeader {
            version: 2,
            width: width.max(1),
            height: height.max(1),
            timestamp,
            title,
        };
        serde_json::to_writer(&mut out, &header).map_err(io::Error::other)?;
        out.write_all(b"\n")?;
        Ok(Self {
            out,
            started: Instant::now(),
        })
    }

    pub fn record(&mut self, frame_bytes: &[u8]) -> io::Result<()> {
        let elapsed = self.started.elapsed().as_secs_f64();
        let text = String::from_utf8_lossy(frame_bytes);
        // Format: [elapsed_seconds, "o", "<ansi>"]
        write!(self.out, "[{elapsed:.4},\"o\",")?;
        serde_json::to_writer(&mut self.out, text.as_ref()).map_err(io::Error::other)?;
        self.out.write_all(b"]\n")
    }

    pub fn flush(&mut self) -> io::Result<()> {
        self.out.flush()
    }
}

impl Drop for CastRecorder {
    fn drop(&mut self) {
        let _ = self.out.flush();
    }
}

/// Updates the terminal window/tab title via OSC 0 only when the displayed text changes.
pub struct TitleBar {
    enabled: bool,
    last: String,
}

impl TitleBar {
    pub fn new() -> Self {
        Self {
            enabled: io::stdout().is_terminal(),
            last: String::new(),
        }
    }

    pub fn set(&mut self, out: &mut impl Write, title: &str) -> io::Result<()> {
        if !self.enabled || self.last == title {
            return Ok(());
        }
        self.last.clear();
        self.last.push_str(title);
        // Strip control characters so untrusted song metadata cannot terminate OSC early.
        out.write_all(b"\x1b]0;")?;
        for ch in title.chars().filter(|c| !c.is_control()) {
            let mut buf = [0u8; 4];
            out.write_all(ch.encode_utf8(&mut buf).as_bytes())?;
        }
        out.write_all(b"\x07")
    }
}

impl Drop for TitleBar {
    fn drop(&mut self) {
        if self.enabled && !self.last.is_empty() {
            let mut out = io::stdout().lock();
            let _ = out.write_all(b"\x1b]0;\x07");
            let _ = out.flush();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cast_recorder_writes_valid_asciinema_v2_lines() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("run.cast");
        {
            let mut rec = CastRecorder::open(&path, 96, 28, "Fretline Test").unwrap();
            rec.record(b"\x1b[Hhello\n").unwrap();
            rec.record(b"\x1b[Hworld\n").unwrap();
            rec.flush().unwrap();
        }
        let text = std::fs::read_to_string(&path).unwrap();
        let mut lines = text.lines();
        let header: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(header["version"], 2);
        assert_eq!(header["width"], 96);
        assert_eq!(header["height"], 28);
        assert_eq!(header["title"], "Fretline Test");

        let ev1: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(ev1[1], "o");
        assert_eq!(ev1[2], "\x1b[Hhello\n");

        let ev2: serde_json::Value = serde_json::from_str(lines.next().unwrap()).unwrap();
        assert_eq!(ev2[2], "\x1b[Hworld\n");
    }

    #[test]
    fn title_bar_throttles_identical_updates_and_strips_controls() {
        let mut tb = TitleBar {
            enabled: true,
            last: String::new(),
        };
        let mut out = Vec::new();
        tb.set(&mut out, "Fretline\x07 — Test").unwrap();
        assert_eq!(out, b"\x1b]0;Fretline \xe2\x80\x94 Test\x07");
        out.clear();
        tb.set(&mut out, "Fretline\x07 — Test").unwrap();
        assert!(out.is_empty());
        tb.enabled = false; // avoid writing to stdout in Drop during test
    }
}

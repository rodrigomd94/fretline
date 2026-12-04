//! A catalog contains IDs, not arbitrary URLs or client-side filenames.
use serde::Deserialize;
use std::{
    ffi::OsStr,
    fs,
    io::{self, Read},
    process::{Command, Stdio},
};

fn base(raw: &str) -> Result<String, String> {
    let url = raw.trim().trim_end_matches('/');
    let rest = url
        .strip_prefix("https://")
        .or_else(|| url.strip_prefix("http://"))
        .ok_or("Song server URL must start with http:// or https://")?;
    if rest.split('/').next().unwrap_or("").is_empty()
        || !url.is_ascii()
        || url
            .bytes()
            .any(|b| b.is_ascii_control() || b.is_ascii_whitespace())
        || url.contains(['?', '#', '@', '\\'])
    {
        return Err("Use an HTTP(S) base URL without credentials, query or fragment".into());
    }
    Ok(url.to_owned())
}

pub fn saved() -> Result<Option<String>, String> {
    let Some(dir) = crate::config_dir() else {
        return Ok(None);
    };
    match fs::read_to_string(dir.join("song_server")) {
        Ok(s) => base(&s).map(Some),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(e.to_string()),
    }
}

pub fn configure(arg: Option<&OsStr>) -> Result<(), String> {
    let Some(arg) = arg else {
        println!(
            "Song server: {}",
            saved()?.as_deref().unwrap_or("off (local library)")
        );
        return Ok(());
    };
    let dir = crate::config_dir().ok_or("No user config directory")?;
    let path = dir.join("song_server");
    if arg == "off" {
        match fs::remove_file(path) {
            Ok(()) => (),
            Err(e) if e.kind() == io::ErrorKind::NotFound => (),
            Err(e) => return Err(e.to_string()),
        }
        println!("Using local library.");
        return Ok(());
    }
    let url = base(arg.to_str().ok_or("Invalid server URL")?)?;
    crate::atomic_write(&path, url.as_bytes()).map_err(|e| e.to_string())?;
    let _ = crate::settings::save_server_enabled(true);
    println!("Song server saved: {url}");
    Ok(())
}

// Bound memory even on chunked responses. Don't follow redirects or load
// user curl configuration (which could change protocols or output handling).
fn fetch(url: &str, limit: usize) -> Result<Vec<u8>, String> {
    let mut child = Command::new("curl")
        .args([
            "-q",
            "--fail",
            "--silent",
            "--show-error",
            "--globoff",
            "--proto",
            "=https,http",
            "--connect-timeout",
            "5",
            "--max-time",
            "20",
            "--",
            url,
        ])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| format!("Cannot start curl: {e}"))?;
    let mut bytes = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(limit as u64 + 1)
        .read_to_end(&mut bytes);
    if bytes.len() > limit || read.is_err() {
        let _ = child.kill();
    }
    let output = child.wait_with_output().map_err(|e| e.to_string())?;
    read.map_err(|e| e.to_string())?;
    if bytes.len() > limit {
        return Err("Song server response exceeds size limit".into());
    }
    if !output.status.success() {
        return Err(format!(
            "Song server request failed: {}",
            String::from_utf8_lossy(&output.stderr).trim()
        ));
    }
    Ok(bytes)
}

#[derive(Deserialize)]
struct Record {
    id: String,
    title: String,
    chart: String,
    audio: String,
}

pub struct Entry {
    pub title: String,
    prefix: String,
    chart: String,
    pub audio_url: String,
}

pub fn catalog(url: &str) -> Result<Vec<Entry>, String> {
    let base = base(url)?;
    let bytes = fetch(&format!("{base}/v1/catalog.json"), 8 << 20)?;
    parse_catalog(&base, &bytes)
}

fn parse_catalog(base: &str, bytes: &[u8]) -> Result<Vec<Entry>, String> {
    let records: Vec<Record> =
        serde_json::from_slice(bytes).map_err(|e| format!("Invalid song catalog: {e}"))?;
    records
        .into_iter()
        .map(|r| {
            if r.id.len() != 32
                || !r.id.bytes().all(|b| b.is_ascii_hexdigit())
                || !matches!(r.chart.as_str(), "chart" | "mid")
                || !matches!(r.audio.as_str(), "opus" | "ogg" | "mp3" | "wav" | "flac")
            {
                return Err("Invalid song catalog entry".into());
            }
            let prefix = format!("{base}/v1/songs/{}", r.id);
            Ok(Entry {
                title: r.title,
                chart: r.chart,
                audio_url: format!("{prefix}/audio.{}", r.audio),
                prefix,
            })
        })
        .collect()
}

impl Entry {
    pub fn chart(&self) -> Result<tempfile::TempDir, String> {
        let name = format!("notes.{}", self.chart);
        let bytes = fetch(&format!("{}/{name}", self.prefix), 16 << 20)?;
        let dir = tempfile::Builder::new()
            .prefix("fretline-chart-")
            .tempdir()
            .map_err(|e| e.to_string())?;
        fs::write(dir.path().join(name), bytes).map_err(|e| e.to_string())?;
        Ok(dir)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn catalog_assets_stay_under_the_configured_origin() {
        let base = base("https://lan.example/music/").unwrap();
        let data = r#"[{"id":"00001111222233334444555566667777","title":"Test","chart":"mid","audio":"opus"}]"#;
        let items = parse_catalog(&base, data.as_bytes()).unwrap();
        assert_eq!(
            items[0].audio_url,
            "https://lan.example/music/v1/songs/00001111222233334444555566667777/audio.opus"
        );
        assert!(parse_catalog(&base, data.replace("mid", "../notes").as_bytes()).is_err());
        assert!(parse_catalog(&base, data.replace("opus", "m3u8").as_bytes()).is_err());
    }
}

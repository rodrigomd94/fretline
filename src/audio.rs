use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

const FORMATS: [&str; 5] = ["opus", "ogg", "mp3", "wav", "flac"];

pub fn is_supported_audio_stem(name: &str) -> Option<(&'static str, usize)> {
    let (stem, ext) = name.rsplit_once('.')?;
    let rank = FORMATS.iter().position(|&s| s.eq_ignore_ascii_case(ext))?;
    // Only these ASCII names enter the lavfi graph. Never interpolate the folder path.
    let canonical = [
        "song", "guitar", "rhythm", "bass", "keys", "drums", "drums_1", "drums_2", "drums_3",
        "drums_4", "vocals", "vocals_1", "vocals_2", "crowd",
    ]
    .into_iter()
    .find(|&allowed| stem.eq_ignore_ascii_case(allowed))?;
    Some((canonical, rank))
}

pub fn has_playable_audio<'a>(names: impl IntoIterator<Item = &'a str>) -> bool {
    names
        .into_iter()
        .any(|name| is_supported_audio_stem(name).is_some_and(|(stem, _)| stem != "crowd"))
}

pub struct SongAudio {
    dir: PathBuf,
    files: Vec<String>,
    stream: Option<String>,
}

impl SongAudio {
    pub fn for_library(dir: &Path, stream: Option<&str>) -> Result<Self, String> {
        match stream {
            None => Self::discover(dir),
            Some(url) => Ok(Self {
                dir: dir.to_owned(),
                files: Vec::new(),
                stream: Some(url.to_owned()),
            }),
        }
    }

    pub fn discover(dir: &Path) -> Result<Self, String> {
        let mut stems: BTreeMap<&'static str, (usize, String)> = BTreeMap::new();
        for e in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            let Some((stem, rank)) = is_supported_audio_stem(&name) else {
                continue;
            };
            let is_file = e.file_type().is_ok_and(|t| t.is_file())
                || (e.file_type().is_ok_and(|t| t.is_symlink()) && e.path().is_file());
            if !is_file {
                continue;
            }
            let v = stems.entry(stem).or_insert((usize::MAX, String::new()));
            if (rank, &name) < (v.0, &v.1) {
                *v = (rank, name);
            }
        }
        if stems.keys().all(|&s| s == "crowd") {
            return Err("no supported backing or instrument audio".into());
        }
        Ok(Self {
            dir: dir.to_owned(),
            files: stems.into_values().map(|(_, s)| s).collect(),
            stream: None,
        })
    }

    // Return the offset from the player clock to absolute chart time. Native
    // file seeks report absolute time; a trimmed filter graph starts at zero.
    pub fn input(&self, cmd: &mut Command, start: f64, end: Option<f64>) -> f64 {
        cmd.current_dir(&self.dir);
        if let Some(url) = &self.stream {
            // Don't probe playlists or nested formats from a remote library.
            let ext = url.rsplit('.').next().unwrap_or("");
            cmd.args(["-f", if ext == "opus" { "ogg" } else { ext }]);
            let protocols = if url.starts_with("https://") {
                cmd.args(["-tls_verify", "1"]);
                "https,tcp,tls"
            } else {
                "http,tcp"
            };
            cmd.args([
                "-protocol_whitelist",
                protocols,
                "-rw_timeout",
                "10000000",
                "-noinfbuf",
            ]);
        } else {
            cmd.args(["-protocol_whitelist", "file"]);
        }
        if self.stream.is_some() || self.files.len() == 1 {
            cmd.args(["-threads", "1"]);
            if start > 0. {
                cmd.args(["-ss", &start.to_string()]);
            }
            if let Some(end) = end {
                cmd.args(["-t", &(end - start).to_string()]);
            }
            cmd.arg("-i")
                .arg(self.stream.as_deref().unwrap_or_else(|| &self.files[0]));
            return 0.;
        }
        cmd.args(["-filter_threads", "1"]);
        let mut graph = String::with_capacity(self.files.len() * 96 + 64);
        // Seek demuxers close to `start` so resuming or looping late in a song
        // doesn't decode and discard minutes of every stem on low-power CPUs.
        let seek_point = (start > 1.0).then_some((start - 0.5).max(0.0));
        for (i, file) in self.files.iter().enumerate() {
            let _ = write!(graph, "amovie={file}:dec_threads=1");
            if let Some(sp) = seek_point {
                let _ = write!(graph, ":seek_point={sp:.3}");
            }
            let _ = write!(
                graph,
                ",aresample=48000,aformat=channel_layouts=stereo[s{i}];"
            );
        }
        for i in 0..self.files.len() {
            let _ = write!(graph, "[s{i}]");
        }
        // Keep authored relative stem levels, without gain changes when a short stem ends.
        let _ = write!(
            graph,
            "amix=inputs={}:duration=longest:normalize=0",
            self.files.len()
        );
        if start > 0. || end.is_some() {
            let _ = write!(graph, ",atrim=start={start}");
            if let Some(end) = end {
                let _ = write!(graph, ":end={end}");
            }
            graph.push_str(",asetpts=PTS-STARTPTS");
        }
        cmd.args(["-f", "lavfi", "-i", &graph]);
        start
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn discovers_stems_by_format_rank_and_rejects_crowd_only() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("crowd.ogg"), b"").unwrap();
        fs::write(dir.path().join("preview.ogg"), b"").unwrap();
        assert!(SongAudio::discover(dir.path()).is_err());

        fs::write(dir.path().join("Song.MP3"), b"").unwrap();
        fs::write(dir.path().join("song.opus"), b"").unwrap();
        fs::write(dir.path().join("GUITAR.ogg"), b"").unwrap();
        let audio = SongAudio::discover(dir.path()).unwrap();
        assert_eq!(audio.files, vec!["crowd.ogg", "GUITAR.ogg", "song.opus"]);
        assert!(has_playable_audio(["crowd.ogg", "Song.MP3"]));
        assert!(!has_playable_audio(["crowd.ogg", "preview.ogg"]));
    }

    #[test]
    fn multi_stem_seek_uses_seek_point_and_returns_start_offset() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("song.ogg"), b"").unwrap();
        fs::write(dir.path().join("guitar.ogg"), b"").unwrap();
        let audio = SongAudio::discover(dir.path()).unwrap();
        let mut cmd = Command::new("ffplay");
        let offset = audio.input(&mut cmd, 30.0, Some(40.0));
        assert_eq!(offset, 30.0);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let graph = args.last().unwrap();
        assert!(graph.contains("seek_point=29.500"));
        assert!(graph.contains("atrim=start=30:end=40,asetpts=PTS-STARTPTS"));
    }

    #[test]
    fn single_file_seek_uses_native_ss_and_zero_offset() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("song.opus"), b"").unwrap();
        let audio = SongAudio::discover(dir.path()).unwrap();
        let mut cmd = Command::new("ffplay");
        let offset = audio.input(&mut cmd, 12.5, Some(20.0));
        assert_eq!(offset, 0.0);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.windows(2).any(|w| w == ["-ss", "12.5"]));
        assert!(args.windows(2).any(|w| w == ["-t", "7.5"]));
        assert!(args.windows(2).any(|w| w == ["-threads", "1"]));
    }
}

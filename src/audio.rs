use crate::Instrument;
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    path::{Path, PathBuf},
    process::{Child, Command, Stdio},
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

pub fn discover_preview_file(dir: &Path) -> Option<String> {
    let mut best: Option<(usize, String)> = None;
    for entry in fs::read_dir(dir).ok()? {
        let entry = entry.ok()?;
        let Ok(name) = entry.file_name().into_string() else {
            continue;
        };
        let Some((stem, ext)) = name.rsplit_once('.') else {
            continue;
        };
        if !stem.eq_ignore_ascii_case("preview") {
            continue;
        }
        let Some(rank) = FORMATS.iter().position(|&s| s.eq_ignore_ascii_case(ext)) else {
            continue;
        };
        let is_file = entry.file_type().is_ok_and(|t| t.is_file())
            || (entry.file_type().is_ok_and(|t| t.is_symlink()) && entry.path().is_file());
        if !is_file {
            continue;
        }
        if best.as_ref().is_none_or(|b| (rank, &name) < (b.0, &b.1)) {
            best = Some((rank, name));
        }
    }
    best.map(|(_, name)| name)
}

#[derive(Default)]
pub struct PreviewPlayer {
    child: Option<Child>,
}

impl PreviewPlayer {
    pub fn stop(&mut self) {
        if let Some(mut child) = self.child.take() {
            let _ = child.kill();
            let _ = child.wait();
        }
    }

    pub fn is_playing(&mut self) -> bool {
        let Some(child) = &mut self.child else {
            return false;
        };
        match child.try_wait() {
            Ok(Some(_)) | Err(_) => {
                self.child = None;
                false
            }
            Ok(None) => true,
        }
    }

    fn build_local_command(dir: &Path, preview_start_ms: Option<u64>) -> Option<Command> {
        let mut cmd = Command::new("ffplay");
        cmd.current_dir(dir)
            .args([
                "-nodisp",
                "-autoexit",
                "-loglevel",
                "quiet",
                "-nostats",
                "-volume",
                "70",
                "-protocol_whitelist",
                "file",
            ])
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null());
        if let Some(preview_file) = discover_preview_file(dir) {
            cmd.args([
                "-t",
                "20",
                "-i",
                &preview_file,
                "-af",
                "asetpts=PTS-STARTPTS,afade=t=in:d=0.6,afade=t=out:st=18:d=2",
            ]);
            Some(cmd)
        } else if let Ok(audio) = SongAudio::discover(dir) {
            let start = preview_start_ms.map_or(20.0, |ms| ms as f64 / 1000.0);
            let duration = 18.0;
            if audio.stems.len() == 1 {
                cmd.args([
                    "-ss",
                    &format!("{start:.3}"),
                    "-t",
                    &format!("{duration:.3}"),
                    "-i",
                    &audio.stems[0].1,
                    "-af",
                    "asetpts=PTS-STARTPTS,afade=t=in:d=0.6,afade=t=out:st=16:d=2",
                ]);
            } else {
                let files: Vec<String> = audio.stems.iter().map(|(_, f)| f.clone()).collect();
                let mut graph = SongAudio::lavfi_graph(&files, start, Some(start + duration), 1.0);
                graph.push_str(",afade=t=in:d=0.6,afade=t=out:st=16:d=2");
                cmd.args(["-filter_threads", "1", "-f", "lavfi", "-i", &graph]);
            }
            Some(cmd)
        } else {
            None
        }
    }

    fn build_remote_command(url: &str, preview_start_ms: Option<u64>) -> Command {
        let start = preview_start_ms.map_or(20.0, |ms| ms as f64 / 1000.0);
        let protocols = if url.starts_with("https://") {
            "https,tcp,tls"
        } else {
            "http,tcp"
        };
        let mut cmd = Command::new("ffplay");
        cmd.args([
            "-nodisp",
            "-autoexit",
            "-loglevel",
            "quiet",
            "-nostats",
            "-volume",
            "70",
            "-protocol_whitelist",
            protocols,
            "-ss",
            &format!("{start:.3}"),
            "-t",
            "18",
            "-i",
            url,
            "-af",
            "asetpts=PTS-STARTPTS,afade=t=in:d=0.6,afade=t=out:st=16:d=2",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
        cmd
    }

    pub fn start_local(&mut self, dir: &Path, preview_start_ms: Option<u64>) {
        self.stop();
        if let Some(mut cmd) = Self::build_local_command(dir, preview_start_ms) {
            self.child = cmd.spawn().ok();
        }
    }

    pub fn start_remote(&mut self, url: &str, preview_start_ms: Option<u64>) {
        self.stop();
        self.child = Self::build_remote_command(url, preview_start_ms)
            .spawn()
            .ok();
    }
}

impl Drop for PreviewPlayer {
    fn drop(&mut self) {
        self.stop();
    }
}

pub struct SongAudio {
    dir: PathBuf,
    stems: Vec<(&'static str, String)>,
    stream: Option<String>,
}

/// Local stem partition for real-time per-instrument muting/ducking.
#[derive(Debug, PartialEq, Eq)]
pub struct StemPlan {
    pub backing: Vec<String>,
    /// Dedicated controllable stems (`file`, and which player indices `0..` control it).
    pub controllable: Vec<(String, Vec<usize>)>,
}

impl SongAudio {
    pub fn for_library(dir: &Path, stream: Option<&str>) -> Result<Self, String> {
        match stream {
            None => Self::discover(dir),
            Some(url) => Ok(Self {
                dir: dir.to_owned(),
                stems: Vec::new(),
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
            stems: stems.into_iter().map(|(k, (_, s))| (k, s)).collect(),
            stream: None,
        })
    }

    /// Partition local stems into a backing mix and per-player controllable instrument stems.
    /// Returns `None` for remote HTTP streams (single pre-mixed file).
    pub fn stem_plan(&self, players: &[Instrument]) -> Option<StemPlan> {
        if self.stream.is_some() || self.stems.is_empty() {
            return None;
        }
        let has_stem = |name: &str| self.stems.iter().any(|(k, _)| *k == name);
        let mut claimed: BTreeMap<&'static str, Vec<usize>> = BTreeMap::new();
        for (idx, part) in players.iter().enumerate() {
            let target = match part {
                Instrument::Lead => has_stem("guitar").then_some("guitar"),
                Instrument::Bass => has_stem("bass").then_some("bass"),
                Instrument::Rhythm => has_stem("rhythm").then_some("rhythm"),
                Instrument::Coop => {
                    if has_stem("rhythm") {
                        Some("rhythm")
                    } else if has_stem("guitar") {
                        Some("guitar")
                    } else {
                        None
                    }
                }
            };
            if let Some(stem) = target {
                claimed.entry(stem).or_default().push(idx);
            }
        }
        // Only isolate controllable stems when at least one non-crowd backing stem remains,
        // so missing a note never silences the entire song.
        let has_backing = self
            .stems
            .iter()
            .any(|(k, _)| *k != "crowd" && !claimed.contains_key(k));
        if !has_backing {
            claimed.clear();
        }
        let mut backing = Vec::new();
        let mut controllable = Vec::new();
        for (stem, file) in &self.stems {
            if let Some(owners) = claimed.remove(stem) {
                controllable.push((file.clone(), owners));
            } else {
                backing.push(file.clone());
            }
        }
        Some(StemPlan {
            backing,
            controllable,
        })
    }

    /// Build an `ffmpeg` command decoding a local group of stems into 48 kHz stereo `s16le` PCM on stdout.
    pub fn decode_pcm_command(
        &self,
        files: &[String],
        start: f64,
        end: Option<f64>,
        speed: f64,
    ) -> Command {
        let speed = speed.clamp(0.5, 1.0);
        let slowed = (speed - 1.0).abs() > 1e-3;
        let mut cmd = Command::new("ffmpeg");
        cmd.current_dir(&self.dir).args([
            "-hide_banner",
            "-loglevel",
            "error",
            "-nostdin",
            "-protocol_whitelist",
            "file",
            "-threads",
            "1",
        ]);
        if files.len() == 1 {
            if start > 0. {
                cmd.args(["-ss", &format!("{start:.6}")]);
            }
            if let Some(end) = end {
                cmd.args(["-t", &format!("{:.6}", (end - start).max(0.0))]);
            }
            cmd.args(["-i", &files[0]]);
            if slowed {
                cmd.args(["-af", &format!("atempo={speed:.4}")]);
            }
        } else {
            cmd.args(["-filter_threads", "1"]);
            let graph = Self::lavfi_graph(files, start, end, speed);
            cmd.args(["-f", "lavfi", "-i", &graph]);
        }
        cmd.args([
            "-vn", "-sn", "-f", "s16le", "-ac", "2", "-ar", "48000", "pipe:1",
        ]);
        cmd
    }

    fn lavfi_graph(files: &[String], start: f64, end: Option<f64>, speed: f64) -> String {
        let mut graph = String::with_capacity(files.len() * 96 + 80);
        // Seek demuxers close to `start` so resuming or looping late in a song
        // doesn't decode and discard minutes of every stem on low-power CPUs.
        let seek_point = (start > 1.0).then_some((start - 0.5).max(0.0));
        for (i, file) in files.iter().enumerate() {
            let _ = write!(graph, "amovie={file}:dec_threads=1");
            if let Some(sp) = seek_point {
                let _ = write!(graph, ":seek_point={sp:.3}");
            }
            let _ = write!(
                graph,
                ",aresample=48000,aformat=channel_layouts=stereo[s{i}];"
            );
        }
        for i in 0..files.len() {
            let _ = write!(graph, "[s{i}]");
        }
        // Keep authored relative stem levels, without gain changes when a short stem ends.
        let _ = write!(
            graph,
            "amix=inputs={}:duration=longest:normalize=0",
            files.len()
        );
        if start > 0. || end.is_some() {
            let _ = write!(graph, ",atrim=start={start}");
            if let Some(end) = end {
                let _ = write!(graph, ":end={end}");
            }
            graph.push_str(",asetpts=PTS-STARTPTS");
        }
        if (speed - 1.0).abs() > 1e-3 {
            let _ = write!(graph, ",atempo={speed:.4}");
        }
        graph
    }

    // Return the offset from the player clock to absolute chart time. Native
    // file seeks report absolute time; trimmed or slowed graphs start at zero.
    pub fn input(&self, cmd: &mut Command, start: f64, end: Option<f64>, speed: f64) -> f64 {
        let speed = speed.clamp(0.5, 1.0);
        let slowed = (speed - 1.0).abs() > 1e-3;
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
        if self.stream.is_some() || self.stems.len() == 1 {
            cmd.args(["-threads", "1"]);
            if start > 0. {
                cmd.args(["-ss", &start.to_string()]);
            }
            if let Some(end) = end {
                cmd.args(["-t", &(end - start).to_string()]);
            }
            cmd.arg("-i")
                .arg(self.stream.as_deref().unwrap_or_else(|| &self.stems[0].1));
            if slowed {
                cmd.args(["-af", &format!("asetpts=PTS-STARTPTS,atempo={speed:.4}")]);
                return start;
            }
            return 0.;
        }
        cmd.args(["-filter_threads", "1"]);
        let files: Vec<String> = self.stems.iter().map(|(_, f)| f.clone()).collect();
        let graph = Self::lavfi_graph(&files, start, end, speed);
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
        let files: Vec<&str> = audio.stems.iter().map(|(_, f)| f.as_str()).collect();
        assert_eq!(files, vec!["crowd.ogg", "GUITAR.ogg", "song.opus"]);
        assert!(has_playable_audio(["crowd.ogg", "Song.MP3"]));
        assert!(!has_playable_audio(["crowd.ogg", "preview.ogg"]));

        // Stem plan isolates lead guitar while keeping song + crowd in backing.
        let plan = audio.stem_plan(&[Instrument::Lead]).unwrap();
        assert_eq!(plan.backing, vec!["crowd.ogg", "song.opus"]);
        assert_eq!(plan.controllable, vec![("GUITAR.ogg".into(), vec![0])]);

        // Single-stem song keeps audio in backing so misses never silence the entire track.
        let single = tempfile::tempdir().unwrap();
        fs::write(single.path().join("guitar.ogg"), b"").unwrap();
        let only_guitar = SongAudio::discover(single.path()).unwrap();
        let plan = only_guitar.stem_plan(&[Instrument::Lead]).unwrap();
        assert_eq!(plan.backing, vec!["guitar.ogg"]);
        assert!(plan.controllable.is_empty());
    }

    #[test]
    fn multi_stem_seek_uses_seek_point_and_returns_start_offset() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("song.ogg"), b"").unwrap();
        fs::write(dir.path().join("guitar.ogg"), b"").unwrap();
        let audio = SongAudio::discover(dir.path()).unwrap();
        let mut cmd = Command::new("ffplay");
        let offset = audio.input(&mut cmd, 30.0, Some(40.0), 0.75);
        assert_eq!(offset, 30.0);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let graph = args.last().unwrap();
        assert!(graph.contains("seek_point=29.500"));
        assert!(graph.contains("atrim=start=30:end=40,asetpts=PTS-STARTPTS,atempo=0.7500"));
    }

    #[test]
    fn single_file_seek_uses_native_ss_and_zero_offset() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("song.opus"), b"").unwrap();
        let audio = SongAudio::discover(dir.path()).unwrap();
        let mut cmd = Command::new("ffplay");
        let offset = audio.input(&mut cmd, 12.5, Some(20.0), 1.0);
        assert_eq!(offset, 0.0);
        let args: Vec<_> = cmd
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.windows(2).any(|w| w == ["-ss", "12.5"]));
        assert!(args.windows(2).any(|w| w == ["-t", "7.5"]));
        assert!(args.windows(2).any(|w| w == ["-threads", "1"]));
    }

    #[test]
    fn preview_commands_reset_pts_before_fade_on_all_paths() {
        let dir = tempfile::tempdir().unwrap();
        fs::write(dir.path().join("song.ogg"), b"").unwrap();
        let single = PreviewPlayer::build_local_command(dir.path(), Some(45_000)).unwrap();
        let args: Vec<_> = single
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(args.windows(2).any(|w| w == ["-ss", "45.000"]));
        assert!(
            args.iter()
                .any(|a| a.contains("asetpts=PTS-STARTPTS,afade=t=in:d=0.6,afade=t=out:st=16:d=2"))
        );

        fs::write(dir.path().join("guitar.ogg"), b"").unwrap();
        let multi = PreviewPlayer::build_local_command(dir.path(), None).unwrap();
        let m_args: Vec<_> = multi
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(m_args.windows(2).any(|w| w == ["-f", "lavfi"]));
        assert!(
            m_args
                .iter()
                .any(|a| a.contains("asetpts=PTS-STARTPTS,afade=t=in:d=0.6,afade=t=out:st=16:d=2"))
        );

        fs::write(dir.path().join("preview.ogg"), b"").unwrap();
        let dedicated = PreviewPlayer::build_local_command(dir.path(), None).unwrap();
        let d_args: Vec<_> = dedicated
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(d_args.windows(2).any(|w| w == ["-i", "preview.ogg"]));
        assert!(
            d_args
                .iter()
                .any(|a| a.contains("asetpts=PTS-STARTPTS,afade="))
        );

        let remote = PreviewPlayer::build_remote_command("http://127.0.0.1:8787/s.ogg", None);
        let r_args: Vec<_> = remote
            .get_args()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        assert!(
            r_args
                .iter()
                .any(|a| a.contains("asetpts=PTS-STARTPTS,afade="))
        );
    }
}

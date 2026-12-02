use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    process::Command,
};

pub struct SongAudio {
    dir: PathBuf,
    files: Vec<String>,
}

impl SongAudio {
    pub fn discover(dir: &Path) -> Result<Self, String> {
        let formats = ["opus", "ogg", "mp3", "wav", "flac"];
        let mut stems = BTreeMap::new();
        for e in fs::read_dir(dir).map_err(|e| e.to_string())? {
            let e = e.map_err(|e| e.to_string())?;
            let Ok(name) = e.file_name().into_string() else {
                continue;
            };
            let lower = name.to_ascii_lowercase();
            let Some((stem, ext)) = lower.rsplit_once('.') else {
                continue;
            };
            let Some(rank) = formats.iter().position(|&s| s == ext) else {
                continue;
            };
            // Only these ASCII names enter the lavfi graph. Never interpolate the folder path.
            if !matches!(
                stem,
                "song"
                    | "guitar"
                    | "rhythm"
                    | "bass"
                    | "keys"
                    | "drums"
                    | "drums_1"
                    | "drums_2"
                    | "drums_3"
                    | "drums_4"
                    | "vocals"
                    | "vocals_1"
                    | "vocals_2"
                    | "crowd"
            ) || !e.path().is_file()
            {
                continue;
            }
            let v = stems
                .entry(stem.to_string())
                .or_insert((usize::MAX, String::new()));
            if (rank, &name) < (v.0, &v.1) {
                *v = (rank, name);
            }
        }
        if stems.keys().all(|s| s == "crowd") {
            return Err("no supported backing or instrument audio".into());
        }
        Ok(Self {
            dir: dir.to_owned(),
            files: stems.into_values().map(|(_, s)| s).collect(),
        })
    }

    // Return the offset from the player clock to absolute chart time. Native
    // file seeks report absolute time; a trimmed filter graph starts at zero.
    pub fn input(&self, cmd: &mut Command, start: f64, end: Option<f64>) -> f64 {
        cmd.current_dir(&self.dir);
        if self.files.len() == 1 {
            if start > 0. {
                cmd.args(["-ss", &start.to_string()]);
            }
            if let Some(end) = end {
                cmd.args(["-t", &(end - start).to_string()]);
            }
            cmd.arg("-i").arg(&self.files[0]);
            return 0.;
        }
        let mut graph = String::new();
        for (i, file) in self.files.iter().enumerate() {
            graph += &format!(
                "amovie={file}:dec_threads=1,aresample=48000,aformat=channel_layouts=stereo[s{i}];"
            );
        }
        for i in 0..self.files.len() {
            graph += &format!("[s{i}]");
        }
        // Keep authored relative stem levels, without gain changes when a short stem ends.
        graph += &format!(
            "amix=inputs={}:duration=longest:normalize=0",
            self.files.len()
        );
        if start > 0. || end.is_some() {
            graph += &format!(",atrim=start={start}");
            if let Some(end) = end {
                graph += &format!(":end={end}");
            }
            graph += ",asetpts=PTS-STARTPTS";
        }
        cmd.args(["-f", "lavfi", "-i", &graph]);
        start
    }
}

//! Half-block truecolor (`▀`) album art decoder for the Library detail panel.
//! Uses the already-required `ffmpeg` binary so zero image-decoding crates are needed.
use ratatui::{
    style::{Color, Style},
    text::{Line, Span},
};
use std::{
    path::Path,
    process::{Command, Stdio},
};

pub const ART_COLS: usize = 24;
pub const ART_ROWS: usize = 8; // 8 terminal rows = 16 vertical pixels via `▀`

pub fn is_album_art_filename(name: &str) -> bool {
    name.eq_ignore_ascii_case("album.png")
        || name.eq_ignore_ascii_case("album.jpg")
        || name.eq_ignore_ascii_case("album.jpeg")
        || name.eq_ignore_ascii_case("album.webp")
}

/// Convert packed RGB24 pixels (`cols` wide by `rows * 2` tall) into half-block `▀` lines.
pub fn rgb_to_half_blocks(rgb: &[u8], cols: usize, rows: usize) -> Vec<Line<'static>> {
    let expected = cols * rows * 2 * 3;
    if rgb.len() < expected || cols == 0 || rows == 0 {
        return Vec::new();
    }
    let stride = cols * 3;
    let mut lines = Vec::with_capacity(rows);
    for y in 0..rows {
        let top_row = y * 2 * stride;
        let bot_row = (y * 2 + 1) * stride;
        let mut spans = Vec::with_capacity(cols);
        for x in 0..cols {
            let ti = top_row + x * 3;
            let bi = bot_row + x * 3;
            let fg = Color::Rgb(rgb[ti], rgb[ti + 1], rgb[ti + 2]);
            let bg = Color::Rgb(rgb[bi], rgb[bi + 1], rgb[bi + 2]);
            spans.push(Span::styled("▀", Style::default().fg(fg).bg(bg)));
        }
        lines.push(Line::from(spans));
    }
    lines
}

/// Decode a local album cover image into a tiny `ART_COLS × ART_ROWS` half-block thumbnail.
pub fn load_thumbnail(path: &Path) -> Option<Vec<Line<'static>>> {
    let px_h = ART_ROWS * 2;
    let vf = format!(
        "scale={ART_COLS}:{px_h}:force_original_aspect_ratio=increase,crop={ART_COLS}:{px_h}"
    );
    let output = Command::new("ffmpeg")
        .args([
            "-nostdin",
            "-hide_banner",
            "-loglevel",
            "error",
            "-protocol_whitelist",
            "file",
            "-threads",
            "1",
            "-i",
        ])
        .arg(path)
        .args([
            "-frames:v",
            "1",
            "-vf",
            &vf,
            "-f",
            "rawvideo",
            "-pix_fmt",
            "rgb24",
            "-",
        ])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let lines = rgb_to_half_blocks(&output.stdout, ART_COLS, ART_ROWS);
    (!lines.is_empty()).then_some(lines)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn converts_rgb24_pixels_into_upper_fg_lower_bg_half_blocks() {
        // 2x2 image: top row red/green, bottom row blue/white -> 1 terminal row of 2 cells.
        let rgb = [
            255, 0, 0, 0, 255, 0, // top
            0, 0, 255, 255, 255, 255, // bottom
        ];
        let lines = rgb_to_half_blocks(&rgb, 2, 1);
        assert_eq!(lines.len(), 1);
        assert_eq!(lines[0].spans.len(), 2);
        assert_eq!(lines[0].spans[0].content, "▀");
        assert_eq!(lines[0].spans[0].style.fg, Some(Color::Rgb(255, 0, 0)));
        assert_eq!(lines[0].spans[0].style.bg, Some(Color::Rgb(0, 0, 255)));
        assert_eq!(lines[0].spans[1].style.fg, Some(Color::Rgb(0, 255, 0)));
        assert_eq!(lines[0].spans[1].style.bg, Some(Color::Rgb(255, 255, 255)));
    }

    #[test]
    fn matches_common_album_art_filenames_case_insensitively() {
        assert!(is_album_art_filename("album.png"));
        assert!(is_album_art_filename("Album.JPG"));
        assert!(is_album_art_filename("ALBUM.jpeg"));
        assert!(!is_album_art_filename("background.png"));
    }
}

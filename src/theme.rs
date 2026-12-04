//! Selectable terminal color themes, including CRT phosphor, Synthwave, and Stealth mode.
use ratatui::style::Color;

#[derive(Clone, Copy, Default, Debug, PartialEq, Eq)]
pub enum Theme {
    #[default]
    Default,
    Crt,
    Amber,
    Synthwave,
    Stealth,
}

impl Theme {
    #[cfg(test)]
    pub const ALL: [Self; 5] = [
        Self::Default,
        Self::Crt,
        Self::Amber,
        Self::Synthwave,
        Self::Stealth,
    ];

    pub const fn name(self) -> &'static str {
        match self {
            Self::Default => "Default",
            Self::Crt => "CRT Green",
            Self::Amber => "Amber Monochrome",
            Self::Synthwave => "Synthwave",
            Self::Stealth => "Stealth (htop)",
        }
    }

    pub const fn cli_name(self) -> &'static str {
        match self {
            Self::Default => "default",
            Self::Crt => "crt",
            Self::Amber => "amber",
            Self::Synthwave => "synthwave",
            Self::Stealth => "stealth",
        }
    }

    pub fn parse(raw: &str) -> Option<Self> {
        match raw.trim().to_ascii_lowercase().as_str() {
            "default" => Some(Self::Default),
            "crt" | "crt-green" | "green" | "phosphor" => Some(Self::Crt),
            "amber" | "amber-monochrome" | "retro" => Some(Self::Amber),
            "synthwave" | "neon" | "vaporwave" => Some(Self::Synthwave),
            "stealth" | "htop" | "boss" | "compiler" => Some(Self::Stealth),
            _ => None,
        }
    }

    pub const fn next(self) -> Self {
        match self {
            Self::Default => Self::Crt,
            Self::Crt => Self::Amber,
            Self::Amber => Self::Synthwave,
            Self::Synthwave => Self::Stealth,
            Self::Stealth => Self::Default,
        }
    }

    pub const fn is_stealth(self) -> bool {
        matches!(self, Self::Stealth)
    }

    /// Foreground SGR parameter for lanes G, R, Y, B, O.
    pub const fn lane_inks(self) -> [&'static str; 5] {
        match self {
            Self::Default => ["92", "91", "93", "94", "38;5;208"],
            Self::Crt => ["38;5;46", "38;5;82", "38;5;118", "38;5;40", "38;5;154"],
            Self::Amber => ["38;5;214", "38;5;208", "38;5;220", "38;5;178", "38;5;226"],
            Self::Synthwave => ["38;5;51", "38;5;201", "38;5;226", "38;5;135", "38;5;208"],
            Self::Stealth => ["32", "36", "33", "34", "37"],
        }
    }

    pub const fn open_ink(self) -> &'static str {
        match self {
            Self::Default => "\x1b[1;95m",
            Self::Crt => "\x1b[1;38;5;154m",
            Self::Amber => "\x1b[1;38;5;226m",
            Self::Synthwave => "\x1b[1;38;5;199m",
            Self::Stealth => "\x1b[1;36m",
        }
    }

    pub const fn open_tail_ink(self) -> &'static str {
        match self {
            Self::Default => "\x1b[95m",
            Self::Crt => "\x1b[38;5;82m",
            Self::Amber => "\x1b[38;5;220m",
            Self::Synthwave => "\x1b[38;5;199m",
            Self::Stealth => "\x1b[36m",
        }
    }

    pub const fn rail_ink(self) -> &'static str {
        match self {
            Self::Default => "",
            Self::Crt => "\x1b[38;5;28m",
            Self::Amber => "\x1b[38;5;130m",
            Self::Synthwave => "\x1b[38;5;93m",
            Self::Stealth => "\x1b[90m",
        }
    }

    pub const fn power_road(self) -> &'static str {
        match self {
            Self::Default => "\x1b[48;5;17m",
            Self::Crt => "\x1b[48;5;22m",
            Self::Amber => "\x1b[48;5;58m",
            Self::Synthwave => "\x1b[48;5;53m",
            Self::Stealth => "\x1b[48;5;235m",
        }
    }

    pub const fn power_rail(self) -> &'static str {
        match self {
            Self::Default => "\x1b[1;94m",
            Self::Crt => "\x1b[1;38;5;46m",
            Self::Amber => "\x1b[1;38;5;226m",
            Self::Synthwave => "\x1b[1;38;5;51m",
            Self::Stealth => "\x1b[1;32m",
        }
    }

    pub const fn star_head_ink(self) -> &'static str {
        match self {
            Self::Default => "\x1b[1;97;44m",
            Self::Crt => "\x1b[1;30;48;5;46m",
            Self::Amber => "\x1b[1;30;48;5;214m",
            Self::Synthwave => "\x1b[1;97;48;5;129m",
            Self::Stealth => "\x1b[1;97;42m",
        }
    }

    pub const fn star_hopo_ink(self) -> &'static str {
        match self {
            Self::Default => "\x1b[1;94m",
            Self::Crt => "\x1b[1;38;5;154m",
            Self::Amber => "\x1b[1;38;5;226m",
            Self::Synthwave => "\x1b[1;38;5;51m",
            Self::Stealth => "\x1b[1;32m",
        }
    }

    pub const fn particle_ink(self) -> &'static str {
        match self {
            Self::Default => "\x1b[1;96m",
            Self::Crt => "\x1b[1;38;5;154m",
            Self::Amber => "\x1b[1;38;5;226m",
            Self::Synthwave => "\x1b[1;38;5;201m",
            Self::Stealth => "\x1b[2;32m",
        }
    }

    pub const fn accent_ratatui(self) -> Color {
        match self {
            Self::Default => Color::Cyan,
            Self::Crt => Color::LightGreen,
            Self::Amber => Color::Yellow,
            Self::Synthwave => Color::LightMagenta,
            Self::Stealth => Color::Green,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn themes_round_trip_and_cycle() {
        let mut t = Theme::Default;
        for expected in Theme::ALL {
            assert_eq!(t, expected);
            assert_eq!(Theme::parse(t.cli_name()), Some(t));
            t = t.next();
        }
        assert_eq!(t, Theme::Default);
        assert_eq!(Theme::parse("htop"), Some(Theme::Stealth));
    }
}

use super::{DIFFICULTIES, Filter, Page, Song, SortMode};
use crate::{art::ART_ROWS, game::Mode, instrument::Selection, theme::Theme};
use crossterm::{
    cursor::Show,
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen},
};
use ratatui::{
    Frame, Terminal,
    backend::CrosstermBackend,
    layout::{Constraint as C, Layout},
    style::{Color, Modifier, Style},
    text::{Line, Span},
    widgets::{Block, BorderType, List, ListItem, ListState, Paragraph, Wrap},
};
use std::{
    collections::BTreeSet,
    io,
    time::{SystemTime, UNIX_EPOCH},
};

pub(super) struct Screen {
    pub terminal: Terminal<CrosstermBackend<io::Stdout>>,
    pub color: bool,
}

impl Screen {
    pub fn open() -> io::Result<Self> {
        let screen = Self {
            terminal: Terminal::new(CrosstermBackend::new(io::stdout()))?,
            color: crate::color_enabled(),
        };
        execute!(io::stdout(), EnterAlternateScreen)?;
        Ok(screen)
    }
}

impl Drop for Screen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), LeaveAlternateScreen, Show);
    }
}

pub(super) struct View<'a> {
    pub songs: &'a [Song],
    pub visible: &'a [usize],
    pub filter: &'a Filter,
    pub favs: &'a BTreeSet<String>,
    pub queue: &'a [String],
    pub sort: SortMode,
    pub cursor: usize,
    pub page: Page,
    pub scanning: bool,
    pub game_mode: Mode,
    pub theme: Theme,
    pub color: bool,
    pub art: Option<&'a [Line<'static>]>,
    pub sources_label: &'a str,
    pub profile_name: &'a str,
    pub preview_playing: bool,
    pub show_badges: bool,
    pub status: &'a str,
}

fn preview_eq_glyphs() -> String {
    const EIGHTHS: [char; 8] = ['▁', '▂', '▃', '▄', '▅', '▆', '▇', '█'];
    let tick = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| (d.as_millis() / 110) as usize);
    (0..6)
        .map(|i| {
            let phase = (tick + i * 3) % 10;
            let level = if phase < 5 { phase + 2 } else { 11 - phase };
            EIGHTHS[level.min(7)]
        })
        .collect()
}

fn difficulty_style(lvl: usize, color: bool) -> Style {
    if !color {
        return Style::default();
    }
    match lvl {
        3 => Style::default()
            .fg(Color::Green)
            .add_modifier(Modifier::BOLD),
        2 => Style::default().fg(Color::Yellow),
        1 => Style::default().fg(Color::Cyan),
        _ => Style::default().fg(Color::Gray),
    }
}

fn format_detail_lines(
    song: &Song,
    mode: Mode,
    favorite: bool,
    previewing: bool,
    color: bool,
    accent_color: Color,
) -> Vec<Line<'static>> {
    let mut lines: Vec<Line<'static>> = Vec::new();
    let title_style = if color {
        Style::default()
            .fg(Color::White)
            .add_modifier(Modifier::BOLD)
    } else {
        Style::default().add_modifier(Modifier::BOLD)
    };
    let muted = if color {
        Style::default().fg(Color::DarkGray)
    } else {
        Style::default()
    };

    lines.push(Line::from(Span::styled(song.title.clone(), title_style)));

    if previewing {
        let eq = preview_eq_glyphs();
        let preview_style = if color {
            Style::default()
                .fg(accent_color)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        lines.push(Line::from(vec![
            Span::styled("♪ Preview  ", preview_style),
            Span::styled(eq, preview_style),
        ]));
    }

    let mut meta = vec![
        Span::styled("Source: ", muted),
        Span::raw(song.source_label().to_string()),
    ];
    if favorite {
        let fav_style = if color {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        meta.push(Span::raw("  ·  "));
        meta.push(Span::styled("★ Favorite", fav_style));
    }
    lines.push(Line::from(meta));

    if let Some(issue) = song.issue {
        let warn = if color {
            Style::default().fg(Color::Red)
        } else {
            Style::default()
        };
        lines.push(Line::from(Span::styled(issue.to_string(), warn)));
        return lines;
    }
    if song.parts.is_empty() {
        lines.push(Line::from(Span::styled(
            "Select to load tracks from server".to_string(),
            muted,
        )));
        return lines;
    }

    lines.push(Line::default());
    for (part, levels) in &song.parts {
        let part_style = if color {
            Style::default()
                .fg(accent_color)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default().add_modifier(Modifier::BOLD)
        };
        let mut spans = vec![Span::styled(format!("{part}: "), part_style)];
        for (j, &lvl) in levels.iter().enumerate() {
            if j > 0 {
                spans.push(Span::styled(" · ", muted));
            }
            spans.push(Span::styled(
                DIFFICULTIES[lvl].to_string(),
                difficulty_style(lvl, color),
            ));
            if let Some(hash) = song.hash
                && let Some(pb) = crate::results::read_best(
                    hash,
                    Selection {
                        part: *part,
                        level: lvl,
                    },
                    mode,
                )
            {
                let pb_style = if color {
                    Style::default().fg(Color::LightGreen)
                } else {
                    Style::default()
                };
                spans.push(Span::styled(format!(" ({pb})"), pb_style));
            }
        }
        lines.push(Line::from(spans));
    }
    lines
}

fn format_compact_details(song: &Song) -> String {
    let src = song.source_label();
    if let Some(issue) = song.issue {
        return format!("{src} · {issue}");
    }
    if song.parts.is_empty() {
        return format!("{src} · Select to load tracks");
    }
    let parts = song
        .parts
        .iter()
        .map(|(part, _)| part.to_string())
        .collect::<Vec<_>>()
        .join(" / ");
    format!("{src} · {parts}")
}

fn rounded_block(title: impl Into<String>, border_style: Style) -> Block<'static> {
    Block::bordered()
        .border_type(BorderType::Rounded)
        .border_style(border_style)
        .title(title.into())
}

impl View<'_> {
    pub fn draw(&self, f: &mut Frame) {
        let area = f.area();
        let [head, search, body, footer] =
            Layout::vertical([C::Length(1), C::Length(3), C::Min(3), C::Length(3)]).areas(area);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let accent_color = self.theme.accent_ratatui();
        let accent = if self.color {
            bold.fg(accent_color)
        } else {
            bold
        };
        let muted_border = if self.color {
            Style::default().fg(Color::DarkGray)
        } else {
            Style::default()
        };
        let profile_tag = if self.profile_name != crate::settings::DEFAULT_PROFILE {
            format!("   Profile: {}", self.profile_name)
        } else {
            String::new()
        };
        let queue_tag = if !self.queue.is_empty() {
            format!("   Setlist: {}", self.queue.len())
        } else {
            String::new()
        };
        let title = format!(
            " FRETLINE  /  LIBRARY    {} / {}   {}   Sort: {}   [{}]   ({}){profile_tag}{queue_tag}{}",
            self.visible.len(),
            self.songs.len(),
            self.filter.mode.label(),
            self.sort.label(),
            self.game_mode.name(),
            self.sources_label,
            if self.scanning { " · Scanning…" } else { "" }
        );
        f.render_widget(Paragraph::new(title).style(accent), head);

        let query = if self.filter.editing {
            format!("{}▏", self.filter.query)
        } else {
            "Type artist or title · / or orange to search".into()
        };
        let query_style = if !self.filter.editing && self.color {
            Style::default().fg(Color::DarkGray)
        } else {
            Style::default()
        };
        f.render_widget(
            Paragraph::new(query)
                .style(query_style)
                .block(rounded_block(
                    if self.filter.editing {
                        " Search · typing "
                    } else {
                        " Search "
                    },
                    if self.filter.editing {
                        accent
                    } else {
                        muted_border
                    },
                )),
            search,
        );

        let selected = self.visible.get(self.cursor).map(|&i| &self.songs[i]);
        let (list, detail) = if area.width >= 76 {
            Layout::horizontal([C::Percentage(62), C::Percentage(38)])
                .areas::<2>(body)
                .into()
        } else {
            Layout::vertical([C::Min(2), C::Length(1)])
                .areas::<2>(body)
                .into()
        };

        let (items, pos, caption): (Vec<ListItem<'_>>, usize, String) = if let Page::Mode(i) =
            self.page
        {
            let mut mode_items = vec![ListItem::new("Solo"), ListItem::new("Couch co-op / Battle")];
            if !self.queue.is_empty() {
                mode_items.push(ListItem::new(format!(
                    "Play Setlist ({} songs)",
                    self.queue.len()
                )));
            }
            (mode_items, i, " Choose how to play ".into())
        } else if let Page::SetlistDiff(d) = self.page {
            (
                DIFFICULTIES.iter().map(|&n| ListItem::new(n)).collect(),
                d,
                format!(
                    " Setlist ({} songs) · Preferred difficulty ",
                    self.queue.len()
                ),
            )
        } else if let (Page::Difficulty { instrument, cursor }, Some(s)) = (self.page, selected) {
            let (part, levels) = &s.parts[instrument];
            (
                levels
                    .iter()
                    .map(|&i| ListItem::new(DIFFICULTIES[i]))
                    .collect(),
                cursor,
                format!(" {part} · Choose difficulty "),
            )
        } else if let (Page::Instrument(i), Some(s)) = (self.page, selected) {
            (
                s.parts
                    .iter()
                    .map(|(part, _)| ListItem::new(part.to_string()))
                    .collect(),
                i,
                " Choose instrument ".into(),
            )
        } else {
            let page_rows = usize::from(list.height.saturating_sub(2)).max(1);
            let start = self
                .cursor
                .saturating_sub(page_rows / 2)
                .min(self.visible.len().saturating_sub(page_rows));
            (
                self.visible
                    .iter()
                    .skip(start)
                    .take(page_rows)
                    .map(|&i| {
                        let s = &self.songs[i];
                        let mut spans = Vec::with_capacity(5);
                        if let Some(qpos) = self.queue.iter().position(|k| k == &s.fav_key()) {
                            let style = if self.color {
                                Style::default()
                                    .fg(Color::Magenta)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                            };
                            spans.push(Span::styled(format!("[#{}] ", qpos + 1), style));
                        }
                        if s.is_favorite(self.favs) {
                            let style = if self.color {
                                Style::default()
                                    .fg(Color::Yellow)
                                    .add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                            };
                            spans.push(Span::styled("★ ", style));
                        }
                        if self.show_badges {
                            let (tag, color) = if s.is_remote() {
                                ("[SRV] ", Color::Cyan)
                            } else {
                                ("[LOC] ", Color::Green)
                            };
                            let style = if self.color {
                                Style::default().fg(color).add_modifier(Modifier::BOLD)
                            } else {
                                Style::default()
                            };
                            spans.push(Span::styled(tag, style));
                        }
                        spans.push(Span::raw(s.title.as_str()));
                        if s.issue.is_some() {
                            let dim = if self.color {
                                Style::default().fg(Color::DarkGray)
                            } else {
                                Style::default()
                            };
                            spans.push(Span::styled("  [unavailable]", dim));
                        }
                        ListItem::new(Line::from(spans))
                    })
                    .collect(),
                self.cursor - start,
                " Songs ".into(),
            )
        };

        let panel = rounded_block(caption, muted_border);
        if items.is_empty() {
            f.render_widget(
                Paragraph::new(if self.scanning {
                    "Scanning…"
                } else {
                    "No matches. Edit the search or change the filter."
                })
                .wrap(Wrap { trim: true })
                .block(panel),
                list,
            );
        } else {
            let mut state = ListState::default().with_selected(Some(pos));
            // Tinted row highlight preserves yellow ★ and magenta [#N] badges in color terminals.
            let highlight_style = if self.color {
                Style::default()
                    .bg(Color::Rgb(22, 42, 58))
                    .fg(Color::White)
                    .add_modifier(Modifier::BOLD)
            } else {
                accent.add_modifier(Modifier::REVERSED)
            };
            f.render_stateful_widget(
                List::new(items)
                    .block(panel)
                    .highlight_symbol("▸ ")
                    .highlight_style(highlight_style),
                list,
                &mut state,
            );
        }

        if area.width >= 76 {
            // When a setlist queue is active and height allows, dock a dedicated Setlist Queue card underneath.
            let show_queue_panel = !self.queue.is_empty() && detail.height >= 12;
            let (detail_area, queue_area) = if show_queue_panel {
                let q_rows = (self.queue.len() as u16 + 2).clamp(4, (detail.height / 3).max(4));
                let [top, bot] = Layout::vertical([C::Min(6), C::Length(q_rows)]).areas(detail);
                (top, Some(bot))
            } else {
                (detail, None)
            };

            let detail_border = if self.color && self.preview_playing {
                Style::default().fg(accent_color)
            } else {
                muted_border
            };
            let block = rounded_block(" Selected song ", detail_border);
            let inner = block.inner(detail_area);
            f.render_widget(block, detail_area);

            let detail_lines = selected.map_or_else(Vec::new, |s| {
                format_detail_lines(
                    s,
                    self.game_mode,
                    s.is_favorite(self.favs),
                    self.preview_playing,
                    self.color,
                    accent_color,
                )
            });

            if let Some(art_lines) = self.art
                && usize::from(inner.height) >= ART_ROWS + 4
                && inner.width >= 24
            {
                let [art_area, text_area] =
                    Layout::vertical([C::Length(ART_ROWS as u16 + 1), C::Min(2)]).areas(inner);
                f.render_widget(Paragraph::new(art_lines.to_vec()), art_area);
                f.render_widget(
                    Paragraph::new(detail_lines).wrap(Wrap { trim: true }),
                    text_area,
                );
            } else {
                f.render_widget(
                    Paragraph::new(detail_lines).wrap(Wrap { trim: true }),
                    inner,
                );
            }

            if let Some(q_area) = queue_area {
                let q_border = if self.color {
                    Style::default().fg(Color::Magenta)
                } else {
                    Style::default()
                };
                let q_title = format!(" Setlist Queue ({}) · F9 play ", self.queue.len());
                let q_block = rounded_block(q_title, q_border);
                let q_inner = q_block.inner(q_area);
                f.render_widget(q_block, q_area);

                let num_style = if self.color {
                    Style::default()
                        .fg(Color::Magenta)
                        .add_modifier(Modifier::BOLD)
                } else {
                    Style::default()
                };
                let max_items = usize::from(q_inner.height);
                let mut q_lines: Vec<Line<'static>> = self
                    .queue
                    .iter()
                    .enumerate()
                    .take(max_items)
                    .map(|(idx, key)| {
                        let label = self
                            .songs
                            .iter()
                            .find(|s| s.fav_key() == *key)
                            .map_or_else(|| key.clone(), |s| s.title.clone());
                        Line::from(vec![
                            Span::styled(format!("{}. ", idx + 1), num_style),
                            Span::raw(label),
                        ])
                    })
                    .collect();
                if self.queue.len() > max_items && max_items > 0 {
                    let dim = if self.color {
                        Style::default().fg(Color::DarkGray)
                    } else {
                        Style::default()
                    };
                    q_lines[max_items - 1] = Line::from(Span::styled(
                        format!("… +{} more", self.queue.len() - (max_items - 1)),
                        dim,
                    ));
                }
                f.render_widget(Paragraph::new(q_lines), q_inner);
            }
        } else {
            let details = selected.map_or_else(String::new, format_compact_details);
            f.render_widget(Paragraph::new(details), detail);
        }

        let key_style = if self.color {
            Style::default()
                .fg(Color::Yellow)
                .add_modifier(Modifier::BOLD)
        } else {
            Style::default()
        };
        let dim = if self.color {
            Style::default().fg(Color::Gray)
        } else {
            Style::default()
        };
        let footer_lines = vec![
            Line::from(Span::raw(self.status)),
            Line::from(vec![
                Span::styled("Enter", key_style),
                Span::styled(": play  ", dim),
                Span::styled("F2", key_style),
                Span::styled(": settings  ", dim),
                Span::styled("F3", key_style),
                Span::styled(": filter  ", dim),
                Span::styled("F4", key_style),
                Span::styled(": co-op  ", dim),
                Span::styled("F5", key_style),
                Span::styled(": rnd  ", dim),
                Span::styled("F6", key_style),
                Span::styled(": ★fav  ", dim),
                Span::styled("F7", key_style),
                Span::styled(": sort  ", dim),
                Span::styled("F8/Tab", key_style),
                Span::styled(": queue  ", dim),
                Span::styled("F9", key_style),
                Span::styled(": setlist", dim),
            ]),
        ];
        f.render_widget(
            Paragraph::new(footer_lines).wrap(Wrap { trim: true }),
            footer,
        );
    }
}

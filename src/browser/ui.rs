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
    widgets::{Block, List, ListItem, ListState, Paragraph, Wrap},
};
use std::{collections::BTreeSet, fmt::Write as _, io};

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
    pub sort: SortMode,
    pub cursor: usize,
    pub page: Page,
    pub scanning: bool,
    pub game_mode: Mode,
    pub theme: Theme,
    pub color: bool,
    pub art: Option<&'a [Line<'static>]>,
    pub sources_label: &'a str,
    pub show_badges: bool,
    pub status: &'a str,
}

fn format_details(song: &Song, mode: Mode, favorite: bool) -> String {
    let mut out = format!(
        "Source: {}{}\n",
        song.source_label(),
        if favorite { "  ·  ★ Favorite" } else { "" }
    );
    if let Some(issue) = song.issue {
        out.push_str(issue);
        return out;
    }
    if song.parts.is_empty() {
        out.push_str("Select to load tracks from server");
        return out;
    }
    for (part, levels) in &song.parts {
        out.push('\n');
        let _ = write!(out, "{part}: ");
        for (j, &lvl) in levels.iter().enumerate() {
            if j > 0 {
                out.push_str(", ");
            }
            out.push_str(DIFFICULTIES[lvl]);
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
                let _ = write!(out, " ({pb})");
            }
        }
    }
    out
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

impl View<'_> {
    pub fn draw(&self, f: &mut Frame) {
        let area = f.area();
        let [head, search, body, footer] =
            Layout::vertical([C::Length(1), C::Length(3), C::Min(3), C::Length(3)]).areas(area);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let accent = if self.color {
            bold.fg(self.theme.accent_ratatui())
        } else {
            bold
        };
        let title = format!(
            " FRETLINE  /  LIBRARY    {} / {}   {}   Sort: {}   [{}]   ({}){}",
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
        f.render_widget(
            Paragraph::new(query).block(
                Block::bordered()
                    .title(if self.filter.editing {
                        " Search · typing "
                    } else {
                        " Search "
                    })
                    .border_style(if self.filter.editing {
                        accent
                    } else {
                        Style::default()
                    }),
            ),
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
            (
                vec![ListItem::new("Solo"), ListItem::new("Couch co-op")],
                i,
                " Choose how to play ".into(),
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
                        let mut spans = Vec::with_capacity(4);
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
                            spans.push(Span::raw("  [unavailable]"));
                        }
                        ListItem::new(Line::from(spans))
                    })
                    .collect(),
                self.cursor - start,
                " Songs ".into(),
            )
        };
        let panel = Block::bordered().title(caption);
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
            f.render_stateful_widget(
                List::new(items)
                    .block(panel)
                    .highlight_symbol("▶ ")
                    .highlight_style(accent.add_modifier(Modifier::REVERSED)),
                list,
                &mut state,
            );
        }
        if area.width >= 76 {
            let name = selected.map_or("", |s| s.title.as_str());
            let details = selected.map_or_else(String::new, |s| {
                format_details(s, self.game_mode, s.is_favorite(self.favs))
            });
            let block = Block::bordered().title(" Selected song ");
            let inner = block.inner(detail);
            f.render_widget(block, detail);
            if let Some(art_lines) = self.art
                && usize::from(inner.height) >= ART_ROWS + 4
                && inner.width >= 24
            {
                let [art_area, text_area] =
                    Layout::vertical([C::Length(ART_ROWS as u16 + 1), C::Min(2)]).areas(inner);
                f.render_widget(Paragraph::new(art_lines.to_vec()), art_area);
                f.render_widget(
                    Paragraph::new(format!("{name}\n\n{details}")).wrap(Wrap { trim: true }),
                    text_area,
                );
            } else {
                f.render_widget(
                    Paragraph::new(format!("{name}\n\n{details}")).wrap(Wrap { trim: true }),
                    inner,
                );
            }
        } else {
            let details = selected.map_or_else(String::new, format_compact_details);
            f.render_widget(Paragraph::new(details), detail);
        }
        f.render_widget(
            Paragraph::new(format!(
                "{}\nEnter/G: play  F2/B: settings  F3/Y: filter  F4: co-op  F5: random  F6: ★fav  F7: sort  Esc/R: back",
                self.status
            ))
            .wrap(Wrap { trim: true }),
            footer,
        );
    }
}

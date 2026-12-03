use super::{DIFFICULTIES, Filter, Page, Song};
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
    widgets::{Block, List, ListState, Paragraph, Wrap},
};
use std::io;

pub(super) struct Screen {
    pub terminal: Terminal<CrosstermBackend<io::Stdout>>,
}
impl Screen {
    pub fn open() -> io::Result<Self> {
        let screen = Self {
            terminal: Terminal::new(CrosstermBackend::new(io::stdout()))?,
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
    pub cursor: usize,
    pub page: Page,
    pub scanning: bool,
    pub status: &'a str,
}
impl View<'_> {
    pub fn draw(&self, f: &mut Frame) {
        let area = f.area();
        let [head, search, body, footer] =
            Layout::vertical([C::Length(1), C::Length(3), C::Min(3), C::Length(3)]).areas(area);
        let bold = Style::default().add_modifier(Modifier::BOLD);
        let accent = if std::env::var_os("NO_COLOR").is_some() {
            bold
        } else {
            bold.fg(Color::Cyan)
        };
        let title = format!(
            " FRETLINE  /  LIBRARY    {} / {}   {}{}",
            self.visible.len(),
            self.songs.len(),
            if self.filter.playable {
                "Playable only"
            } else {
                "All songs"
            },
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
        let details = selected.map_or_else(String::new, |s| {
            s.issue.map(str::to_string).unwrap_or_else(|| {
                s.parts
                    .iter()
                    .map(|(part, _)| part.to_string())
                    .collect::<Vec<_>>()
                    .join(" / ")
            })
        });
        let (list, detail) = if area.width >= 76 {
            let [l, r] = Layout::horizontal([C::Percentage(62), C::Percentage(38)]).areas(body);
            (l, r)
        } else {
            let [l, r] = Layout::vertical([C::Min(2), C::Length(1)]).areas(body);
            (l, r)
        };
        let (items, pos, caption) = if let Page::Mode(i) = self.page {
            (
                vec!["Solo".into(), "Couch co-op".into()],
                i,
                " Choose how to play ".into(),
            )
        } else if let (Page::Difficulty { instrument, cursor }, Some(s)) = (self.page, selected) {
            let (part, levels) = &s.parts[instrument];
            (
                levels
                    .iter()
                    .map(|&i| DIFFICULTIES[i].to_owned())
                    .collect::<Vec<_>>(),
                cursor,
                format!(" {part} · Choose difficulty "),
            )
        } else if let (Page::Instrument(i), Some(s)) = (self.page, selected) {
            (
                s.parts.iter().map(|(part, _)| part.to_string()).collect(),
                i,
                " Choose instrument ".into(),
            )
        } else {
            let page = usize::from(list.height.saturating_sub(2)).max(1);
            let start = self
                .cursor
                .saturating_sub(page / 2)
                .min(self.visible.len().saturating_sub(page));
            (
                self.visible
                    .iter()
                    .skip(start)
                    .take(page)
                    .map(|&i| {
                        let s = &self.songs[i];
                        if s.issue.is_some() {
                            format!("{}  [unavailable]", s.title)
                        } else {
                            s.title.clone()
                        }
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
            f.render_widget(
                Paragraph::new(format!("{name}\n\n{details}"))
                    .block(Block::bordered().title(" Selected song "))
                    .wrap(Wrap { trim: true }),
                detail,
            );
        } else {
            f.render_widget(Paragraph::new(details), detail);
        }
        f.render_widget(
            Paragraph::new(format!(
                "{}\nF4: couch co-op   Enter/green: select   ↑↓/strum: move   Esc/red: back   F2/Blue: settings   F3/Yellow: filter",
                self.status
            ))
            .wrap(Wrap { trim: true }),
            footer,
        );
    }
}

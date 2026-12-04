//! One player, two independent fret masks. Only read the focused terminal.
pub mod couch;
pub use couch::{CouchInputs, CouchKind};

use crate::{guitar::Guitar, instrument::FretMask};
use crossterm::{
    event::{
        self, DisableFocusChange, EnableFocusChange, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers, KeyboardEnhancementFlags as Flags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::supports_keyboard_enhancement,
};
use nix::{
    poll::{PollFd, PollFlags, PollTimeout, poll},
    sys::termios::{self, InputFlags, LocalFlags, SetArg, Termios},
};
use std::{
    io::{self, IsTerminal},
    os::fd::{AsFd, BorrowedFd},
    time::{Duration, Instant},
};

struct Keyboard {
    old: Termios,
    releases: bool,
    enhanced: bool,
}

impl Keyboard {
    fn open() -> io::Result<Self> {
        let stdin = io::stdin();
        let old = termios::tcgetattr(&stdin)?;
        let releases = supports_keyboard_enhancement().unwrap_or(false);
        let mut mode = old.clone();
        // Keep output processing intact: the renderer uses normal newlines.
        mode.local_flags
            .remove(LocalFlags::ICANON | LocalFlags::ECHO | LocalFlags::ISIG | LocalFlags::IEXTEN);
        mode.input_flags
            .remove(InputFlags::ICRNL | InputFlags::IXON);
        termios::tcsetattr(&stdin, SetArg::TCSANOW, &mode)?;
        let kb = Self {
            old,
            releases,
            enhanced: false,
        };
        execute!(io::stdout(), EnableFocusChange)?;
        Ok(kb)
    }

    fn set_game_mode(&mut self, game: bool) -> io::Result<()> {
        let enable = game && self.releases;
        if enable == self.enhanced {
            return Ok(());
        }
        if enable {
            execute!(
                io::stdout(),
                PushKeyboardEnhancementFlags(
                    Flags::DISAMBIGUATE_ESCAPE_CODES
                        | Flags::REPORT_EVENT_TYPES
                        | Flags::REPORT_ALL_KEYS_AS_ESCAPE_CODES
                )
            )?;
        } else {
            execute!(io::stdout(), PopKeyboardEnhancementFlags)?;
        }
        self.enhanced = enable;
        Ok(())
    }
}

impl Drop for Keyboard {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), DisableFocusChange);
        if self.enhanced {
            let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = termios::tcsetattr(io::stdin(), SetArg::TCSANOW, &self.old);
    }
}

/// Typed events returned by `Inputs::events` so callers never overload `KeyCode`.
#[derive(Default)]
pub struct InputBatch {
    pub keys: Vec<KeyCode>,
    pub start_pressed: bool,
    pub power_pressed: bool,
    pub pause_pressed: bool,
    pub guitar_activity: bool,
    pub resized: bool,
}

#[derive(Default)]
pub struct Inputs {
    guitar: Option<Guitar>,
    keyboard: Option<Keyboard>,
    admin_keys: bool, // two guitars claimed: keyboard keeps pause/quit, never plays
    frets: FretMask,
    repeat: MenuRepeat,
    term_size: (u16, u16),
    pub quit: bool,
}

#[derive(Default)]
struct MenuRepeat(Option<(bool, Instant)>);

impl MenuRepeat {
    fn poll(&mut self, now: Instant, direction: Option<bool>, pressed: bool) -> Option<bool> {
        let Some(dir) = direction else {
            self.0 = None;
            return None;
        };
        match self.0 {
            Some((old, due)) if old == dir && !pressed => {
                if now < due {
                    return None;
                }
                self.0 = Some((dir, now + Duration::from_millis(95)));
                Some(dir)
            }
            _ => {
                self.0 = Some((dir, now + Duration::from_millis(365)));
                None
            }
        }
    }

    fn time_until_due(&self) -> Option<Duration> {
        self.0
            .map(|(_, due)| due.saturating_duration_since(Instant::now()))
    }
}

impl Inputs {
    pub fn connect() -> io::Result<Self> {
        let tty = io::stdin().is_terminal() && io::stdout().is_terminal();
        let guitar = if std::env::var_os("FRETLINE_KEYBOARD_ONLY").as_deref()
            == Some(std::ffi::OsStr::new("1"))
        {
            None
        } else {
            match Guitar::connect() {
                Ok(g) => Some(g),
                Err(e) if tty => {
                    eprintln!("Guitar unavailable ({e}); using keyboard.");
                    None
                }
                Err(e) => return Err(e),
            }
        };
        let keyboard = if tty { Some(Keyboard::open()?) } else { None };
        if keyboard.is_none() && guitar.is_none() {
            return Err(io::Error::other(
                "keyboard play requires an interactive terminal",
            ));
        }
        let term_size = if tty {
            crossterm::terminal::size().unwrap_or((80, 24))
        } else {
            (0, 0)
        };
        Ok(Self {
            guitar,
            keyboard,
            admin_keys: false,
            frets: FretMask::EMPTY,
            repeat: MenuRepeat::default(),
            term_size,
            quit: false,
        })
    }

    pub fn terminal_size(&self) -> (u16, u16) {
        if self.term_size != (0, 0) {
            self.term_size
        } else {
            crossterm::terminal::size().unwrap_or((0, 0))
        }
    }

    pub fn held(&self) -> FretMask {
        self.frets | self.guitar.as_ref().map_or(FretMask::EMPTY, Guitar::held)
    }

    pub fn hint(&self) -> &'static str {
        match &self.keyboard {
            Some(k) if k.releases => "Hold A S D F G: frets   Space: strum",
            Some(_) => "Tap A S D F G: toggle frets   0: clear   Space: strum",
            None => "Guitar input",
        }
    }

    pub fn clear_keys(&mut self) {
        self.frets = FretMask::EMPTY;
    }

    pub fn whammy(&self) -> Option<u8> {
        self.guitar.as_ref().and_then(Guitar::mapped_whammy)
    }

    pub fn has_keyboard(&self) -> bool {
        self.keyboard.is_some()
    }

    pub fn wake_fd(&self) -> Option<BorrowedFd<'_>> {
        self.guitar.as_ref().and_then(Guitar::wake_fd)
    }

    pub fn binding_rows(&self) -> Option<Vec<(String, String)>> {
        self.guitar.as_ref().map(Guitar::binding_rows)
    }

    pub fn bind(&mut self, row: usize) -> Result<String, String> {
        let keyboard = self.keyboard.is_some();
        self.guitar
            .as_mut()
            .ok_or("Connect a guitar and reopen the library to map it.")?
            .bind(row, || {
                while keyboard && event::poll(Duration::ZERO)? {
                    match event::read()? {
                        Event::Resize(w, h) => self.term_size = (w, h),
                        Event::Key(k) if k.kind == KeyEventKind::Press => {
                            if k.code == KeyCode::Esc {
                                return Ok(true);
                            }
                            if k.code == KeyCode::Char('c')
                                && k.modifiers.contains(KeyModifiers::CONTROL)
                            {
                                self.quit = true;
                                return Ok(true);
                            }
                        }
                        _ => {}
                    }
                }
                Ok(false)
            })
    }

    /// Block until keyboard input, guitar input, repeat deadline, or `max_wait` expires.
    /// Avoids busy-sleep wakeups on low-power ARM SBCs.
    pub fn wait(&self, max_wait: Option<Duration>) {
        wait_slice(std::slice::from_ref(self), max_wait);
    }

    pub fn events(
        &mut self,
        menu: bool,
        mut input: impl FnMut(Instant, FretMask, FretMask, Option<bool>),
    ) -> io::Result<InputBatch> {
        let mut batch = InputBatch::default();
        let mut pressed = false;
        if let Some(g) = &mut self.guitar {
            let keys = self.frets;
            match g.events(|t, b, h, d| {
                pressed |= d.is_some();
                input(t, b | keys, h | keys, d)
            }) {
                Ok(saw_any) => batch.guitar_activity = saw_any,
                Err(e) => {
                    if self.keyboard.is_none() {
                        return Err(e);
                    }
                    let before = self.held();
                    self.guitar = None;
                    batch.guitar_activity = true;
                    input(Instant::now(), before, keys, None);
                }
            }
        }
        let direction = if menu {
            self.guitar.as_ref().and_then(Guitar::strum_direction)
        } else {
            None
        };
        if self.guitar.as_mut().is_some_and(Guitar::take_start) {
            batch.start_pressed = true;
            batch.guitar_activity = true;
            if !menu {
                batch.pause_pressed = true;
            }
        }
        if self.guitar.as_mut().is_some_and(Guitar::take_power) {
            batch.power_pressed = true;
            batch.guitar_activity = true;
        }
        let now = Instant::now();
        if let Some(dir) = self.repeat.poll(now, direction, pressed) {
            input(now, self.held(), self.held(), Some(dir));
        }
        let Some(k) = &mut self.keyboard else {
            return Ok(batch);
        };
        k.set_game_mode(!menu)?;
        let guitar = self.guitar.as_ref().map_or(FretMask::EMPTY, Guitar::held);
        while event::poll(Duration::ZERO)? {
            let t = Instant::now();
            match event::read()? {
                Event::Resize(w, h) => {
                    self.term_size = (w, h);
                    batch.resized = true;
                }
                Event::FocusLost => {
                    let before = self.frets;
                    self.frets = FretMask::EMPTY;
                    if !before.is_empty() {
                        input(t, before | guitar, guitar, None);
                    }
                }
                Event::Key(key)
                    if key.modifiers.contains(KeyModifiers::CONTROL)
                        && key.code == KeyCode::Char('c') =>
                {
                    self.quit = true;
                    break;
                }
                Event::Key(key)
                    if menu
                        && key.kind == KeyEventKind::Press
                        && !key
                            .modifiers
                            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT) =>
                {
                    batch.keys.push(key.code);
                }
                Event::Key(key) if !menu => {
                    if !self.admin_keys
                        && key.kind == KeyEventKind::Press
                        && key.code == KeyCode::Enter
                    {
                        batch.power_pressed = true;
                        continue;
                    }
                    if key.kind == KeyEventKind::Press
                        && matches!(key.code, KeyCode::Esc | KeyCode::Char('p' | 'P'))
                    {
                        batch.pause_pressed = true;
                        break;
                    }
                    if self.admin_keys {
                        continue;
                    }
                    let before = self.frets | guitar;
                    let strum = game_key(&mut self.frets, k.releases, key);
                    let held = self.frets | guitar;
                    if strum || held != before {
                        input(t, before, held, strum.then_some(true));
                    }
                }
                _ => {}
            }
        }
        Ok(batch)
    }
}

/// Wait on stdin and all active guitar wakeup descriptors simultaneously.
pub fn wait_slice(devices: &[Inputs], max_wait: Option<Duration>) {
    let mut timeout = max_wait;
    for d in devices {
        if let Some(due) = d.repeat.time_until_due() {
            timeout = Some(timeout.map_or(due, |cur| cur.min(due)));
        }
    }
    let stdin = io::stdin();
    let has_kb = devices.iter().any(|d| d.keyboard.is_some());
    let mut fds = Vec::with_capacity(devices.len() + usize::from(has_kb));
    if has_kb {
        fds.push(PollFd::new(stdin.as_fd(), PollFlags::POLLIN));
    }
    for d in devices {
        if let Some(fd) = d.guitar.as_ref().and_then(Guitar::wake_fd) {
            fds.push(PollFd::new(fd, PollFlags::POLLIN));
        }
    }
    if fds.is_empty() {
        std::thread::sleep(timeout.unwrap_or(Duration::from_millis(50)));
        return;
    }
    let poll_timeout = match timeout {
        None => PollTimeout::NONE,
        Some(dur) => {
            let ms = dur.as_millis().min(u128::from(u16::MAX)) as u16;
            PollTimeout::from(ms)
        }
    };
    let _ = poll(&mut fds, poll_timeout);
}

fn game_key(frets: &mut FretMask, releases: bool, key: KeyEvent) -> bool {
    if key.kind == KeyEventKind::Repeat
        || key
            .modifiers
            .intersects(KeyModifiers::CONTROL | KeyModifiers::ALT)
    {
        return false;
    }
    let pressed = key.kind == KeyEventKind::Press;
    match key.code {
        KeyCode::Char(' ') | KeyCode::Up | KeyCode::Down => return pressed,
        KeyCode::Char('0') if pressed => *frets = FretMask::EMPTY,
        KeyCode::Char(c) if let Some(i) = "asdfg".find(c.to_ascii_lowercase()) => {
            if !pressed {
                frets.remove_lane(i);
            } else if releases {
                frets.insert_lane(i);
            } else {
                frets.toggle_lane(i);
            }
        }
        _ => {}
    }
    false
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn menu_repeat_waits_and_stops_on_release_or_gameplay() {
        let start = Instant::now();
        let mut r = MenuRepeat::default();
        let mut step = |ms, dir, press| r.poll(start + Duration::from_millis(ms), dir, press);
        assert_eq!(step(0, Some(true), true), None);
        assert_eq!(step(364, Some(true), false), None);
        assert_eq!(step(365, Some(true), false), Some(true));
        assert_eq!(step(460, Some(true), false), Some(true));
        assert_eq!(step(480, Some(false), true), None);
        assert_eq!(step(850, Some(false), false), Some(false));
        assert_eq!(step(960, None, false), None);
        assert_eq!(step(2000, None, false), None);
    }

    #[test]
    fn chords_releases_repeats_and_toggle_fallback() {
        let mut mask = FretMask::EMPTY;
        let key = |c, kind| KeyEvent::new_with_kind(KeyCode::Char(c), KeyModifiers::NONE, kind);
        use KeyEventKind::*;
        for c in ['a', 'f'] {
            game_key(&mut mask, true, key(c, Press));
        }
        assert_eq!(mask.raw(), 9);
        assert!(game_key(&mut mask, true, key(' ', Press)));
        assert!(!game_key(&mut mask, true, key(' ', Repeat)));
        game_key(&mut mask, true, key('a', Release));
        assert_eq!(mask.raw(), 8);
        game_key(&mut mask, false, key('f', Press));
        assert_eq!(mask.raw(), 0);
    }
}

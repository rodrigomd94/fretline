//! One player, two independent fret masks. Only read the focused terminal.
use crate::guitar::Guitar;
use crossterm::{
    event::{
        self, DisableFocusChange, EnableFocusChange, Event, KeyCode, KeyEvent, KeyEventKind,
        KeyModifiers, KeyboardEnhancementFlags as Flags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    terminal::supports_keyboard_enhancement,
};
use nix::sys::termios::{self, InputFlags, LocalFlags, SetArg, Termios};
use std::{
    io::{self, IsTerminal},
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

#[derive(Default)]
pub struct Inputs {
    guitar: Option<Guitar>,
    keyboard: Option<Keyboard>,
    admin_keys: bool, // two guitars claimed: keyboard keeps pause/quit, never plays
    frets: u8,
    repeat: MenuRepeat,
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
        Ok(Self {
            guitar,
            keyboard,
            admin_keys: false,
            frets: 0,
            repeat: MenuRepeat::default(),
            quit: false,
        })
    }
    pub fn held(&self) -> u8 {
        self.frets | self.guitar.as_ref().map_or(0, Guitar::held)
    }
    pub fn hint(&self) -> &'static str {
        match &self.keyboard {
            Some(k) if k.releases => "Hold A S D F G: frets   Space: strum",
            Some(_) => "Tap A S D F G: toggle frets   0: clear   Space: strum",
            None => "Guitar input",
        }
    }
    pub fn clear_keys(&mut self) {
        self.frets = 0;
    }
    pub fn whammy(&self) -> Option<u8> {
        self.guitar.as_ref().and_then(Guitar::mapped_whammy)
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
                    if let Event::Key(k) = event::read()?
                        && k.kind == KeyEventKind::Press
                    {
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
                }
                Ok(false)
            })
    }
    pub fn events(
        &mut self,
        menu: bool,
        mut input: impl FnMut(Instant, u8, u8, Option<bool>),
    ) -> io::Result<Vec<KeyCode>> {
        // Menu text is not a synthetic guitar press: let the browser decide
        // whether a key edits the query or operates a shortcut.
        let mut menu_keys = Vec::new();
        let mut pressed = false;
        if let Some(g) = &mut self.guitar {
            let keys = self.frets;
            if let Err(e) = g.events(|t, b, h, d| {
                pressed |= d.is_some();
                input(t, b | keys, h | keys, d)
            }) {
                if self.keyboard.is_none() {
                    return Err(e);
                }
                let before = self.held();
                self.guitar = None;
                input(Instant::now(), before, keys, None);
            }
        }
        let direction = if menu {
            self.guitar.as_ref().and_then(Guitar::strum_direction)
        } else {
            None
        };
        if self.guitar.as_mut().is_some_and(Guitar::take_start) {
            menu_keys.push(if menu { KeyCode::F(2) } else { KeyCode::Esc });
        }
        if self.guitar.as_mut().is_some_and(Guitar::take_power) && !menu {
            menu_keys.push(KeyCode::Enter);
        }
        let now = Instant::now();
        if let Some(dir) = self.repeat.poll(now, direction, pressed) {
            input(now, self.held(), self.held(), Some(dir));
        }
        let Some(k) = &mut self.keyboard else {
            return Ok(menu_keys);
        };
        k.set_game_mode(!menu)?;
        let guitar = self.guitar.as_ref().map_or(0, Guitar::held);
        while event::poll(Duration::ZERO)? {
            let t = Instant::now();
            match event::read()? {
                Event::FocusLost => {
                    let before = self.frets;
                    self.frets = 0;
                    if before != 0 {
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
                    menu_keys.push(key.code);
                }
                Event::Key(key) if !menu => {
                    if !self.admin_keys
                        && key.kind == KeyEventKind::Press
                        && key.code == KeyCode::Enter
                    {
                        menu_keys.push(KeyCode::Enter);
                        continue;
                    }
                    if key.kind == KeyEventKind::Press
                        && matches!(key.code, KeyCode::Esc | KeyCode::Char('p' | 'P'))
                    {
                        menu_keys.push(key.code);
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
        Ok(menu_keys)
    }
}

#[path = "couch_inputs.rs"]
mod couch;
pub use couch::CouchInputs;

fn game_key(frets: &mut u8, releases: bool, key: KeyEvent) -> bool {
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
        KeyCode::Char('0') if pressed => *frets = 0,
        KeyCode::Char(c) if let Some(i) = "asdfg".find(c.to_ascii_lowercase()) => {
            let bit = 1 << i;
            if !pressed {
                *frets &= !bit;
            } else if releases {
                *frets |= bit;
            } else {
                *frets ^= bit;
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
        let mut mask = 0;
        let key = |c, kind| KeyEvent::new_with_kind(KeyCode::Char(c), KeyModifiers::NONE, kind);
        use KeyEventKind::*;
        for c in ['a', 'f'] {
            game_key(&mut mask, true, key(c, Press));
        }
        assert_eq!(mask, 9);
        assert!(game_key(&mut mask, true, key(' ', Press)));
        assert!(!game_key(&mut mask, true, key(' ', Repeat)));
        game_key(&mut mask, true, key('a', Release));
        assert_eq!(mask, 8);
        game_key(&mut mask, false, key('f', Press));
        assert_eq!(mask, 0);
    }
}

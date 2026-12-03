use crate::instrument::FretMask;
use std::{
    collections::BTreeMap,
    fmt::Write as _,
    fs::{self, File},
    io::{self, PipeWriter, Read, Write},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::net::UnixStream,
    },
    path::{Path, PathBuf},
    sync::mpsc::{self, Receiver, TryRecvError},
    thread,
    time::Instant,
};

// Linux joydev reports buttons and signed axes (including the strum hat) in
// eight-byte js_event records. Read only the selected joystick, never keyboards.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Control {
    Button(u8),
    Axis(u8, i16),
}

pub const LABELS: [&str; 10] = [
    "Green",
    "Red",
    "Yellow",
    "Blue",
    "Orange",
    "Strum up",
    "Strum down",
    "Start",
    "Whammy",
    "Star power",
];

impl Control {
    fn label(self) -> String {
        match self {
            Self::Button(n) => format!("Button {n}"),
            Self::Axis(n, s) => format!("Axis {n} ({s:+})"),
        }
    }
}

#[derive(Clone, Copy)]
struct Event {
    kind: u8,
    number: u8,
    value: i16,
}

impl Event {
    fn read(file: &mut impl Read) -> io::Result<Self> {
        let mut bytes = [0; 8];
        file.read_exact(&mut bytes)?;
        Ok(Self {
            kind: bytes[6],
            number: bytes[7],
            value: i16::from_ne_bytes([bytes[4], bytes[5]]),
        })
    }

    fn pressed(self) -> Option<Control> {
        match self.kind {
            1 if self.value != 0 => Some(Control::Button(self.number)),
            2 if self.value.unsigned_abs() > 16000 => {
                Some(Control::Axis(self.number, self.value.signum()))
            }
            _ => None,
        }
    }

    fn state(self, control: Control) -> Option<bool> {
        match (self.kind, control) {
            (1, Control::Button(n)) | (2, Control::Axis(n, _)) if n == self.number => {
                Some(self.pressed() == Some(control))
            }
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct WhammyAxis {
    axis: u8,
    rest: i16,
    dir: i16,
}

fn device() -> io::Result<PathBuf> {
    if let Some(path) = std::env::var_os("FRETLINE_JOYSTICK") {
        return Ok(path.into());
    }
    if let Some(path) = fs::read_dir("/dev/input/by-id")
        .ok()
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.path())
        .find(|path| {
            let name = path
                .file_name()
                .unwrap_or_default()
                .to_string_lossy()
                .to_lowercase();
            name.contains("santroller")
                && name.ends_with("-joystick")
                && !name.ends_with("-event-joystick")
        })
    {
        return Ok(path);
    }
    // Never prompt to map an arbitrary joystick (including virtual mice).
    // Outside wired autodetection, only use an unambiguous, known BT profile.
    let mut known = fs::read_dir("/dev/input")?
        .flatten()
        .map(|e| e.path())
        .filter(|p| {
            bluetooth_profile(p).is_some_and(|id| {
                crate::config_dir().is_some_and(|dir| {
                    dir.join("controllers")
                        .join(id)
                        .with_extension("bindings")
                        .is_file()
                })
            })
        });
    match (known.next(), known.next()) {
        (Some(path), None) => Ok(path),
        (Some(_), Some(_)) => Err(io::Error::other(
            "multiple saved Bluetooth guitars connected; set FRETLINE_JOYSTICK=/dev/input/jsN",
        )),
        _ => Err(io::Error::other(
            "no known guitar found; set FRETLINE_JOYSTICK=/dev/input/jsN",
        )),
    }
}

pub struct Guitar {
    path: PathBuf,
    name: String,
    _stop: PipeWriter,
    wake_rx: Option<UnixStream>,
    controls: [Control; 7],
    down: [bool; 7],
    extras: Extras,
    rx: Receiver<(Instant, Event)>,
}

#[derive(Default)]
struct Extras {
    profile: Option<PathBuf>,
    start: Option<u8>,
    whammy: Option<WhammyAxis>,
    axes: BTreeMap<u8, i16>,
    start_down: bool,
    start_edge: bool,
    power: Option<u8>,
    power_down: bool,
    power_edge: bool,
}

impl Extras {
    fn load(profile: Option<PathBuf>, initial_axes: BTreeMap<u8, i16>) -> Self {
        let mut s = Self {
            profile,
            axes: initial_axes,
            ..Default::default()
        };
        if let Some(p) = &s.profile {
            s.power = fs::read_to_string(p.with_extension("power"))
                .ok()
                .and_then(|s| s.trim().parse().ok());
            s.start = fs::read_to_string(p.with_extension("start"))
                .ok()
                .and_then(|s| s.trim().parse().ok());
            if let Ok(text) = fs::read_to_string(p.with_extension("whammy")) {
                let mut v = text.split_whitespace();
                s.whammy = (|| {
                    Some(WhammyAxis {
                        axis: v.next()?.parse().ok()?,
                        rest: v.next()?.parse().ok()?,
                        dir: match v.next()? {
                            "1" => 1,
                            "-1" => -1,
                            _ => return None,
                        },
                    })
                })();
            }
        }
        s
    }

    fn update(&mut self, e: Event) {
        if e.kind & 0x7f == 1 && self.power == Some(e.number) {
            let down = e.value != 0;
            self.power_edge |= e.kind == 1 && down && !self.power_down;
            self.power_down = down;
        }
        if e.kind & 0x7f == 2 {
            self.axes.insert(e.number, e.value);
        }
        if e.kind & 0x7f == 1 && self.start == Some(e.number) {
            let down = e.value != 0;
            self.start_edge |= e.kind == 1 && down && !self.start_down;
            self.start_down = down;
        }
    }

    fn amount(&self) -> u8 {
        let Some(WhammyAxis { axis, rest, dir }) = self.whammy else {
            return 0;
        };
        let rest_i32 = i32::from(rest);
        let current = i32::from(self.axes.get(&axis).copied().unwrap_or(rest));
        let span = if dir > 0 {
            32767 - rest_i32
        } else {
            rest_i32 + 32768
        };
        (((current - rest_i32) * i32::from(dir) * 100) / span.max(1)).clamp(0, 100) as u8
    }
}

fn bluetooth_id(bus: &str, uniq: &str) -> Option<String> {
    let address = uniq.trim();
    if bus.trim() != "0005"
        || address.len() != 17
        || !address
            .split(':')
            .all(|s| s.len() == 2 && s.bytes().all(|b| b.is_ascii_hexdigit()))
    {
        return None;
    }
    Some(format!(
        "bluetooth-{}",
        address.replace(':', "").to_ascii_lowercase()
    ))
}

fn bluetooth_profile(device: &Path) -> Option<String> {
    if device.parent()? != Path::new("/dev/input") {
        return None;
    }
    let name = device.file_name()?.to_str()?;
    let number = name.strip_prefix("js")?;
    if number.is_empty() || !number.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sys = Path::new("/sys/class/input").join(name).join("device");
    bluetooth_id(
        &fs::read_to_string(sys.join("id/bustype")).ok()?,
        &fs::read_to_string(sys.join("uniq")).ok()?,
    )
}

fn profile_path(device: &Path) -> Option<PathBuf> {
    let root = crate::config_dir()?;
    let target = fs::canonicalize(device).ok()?;
    if let Some(id) = bluetooth_profile(&target) {
        return Some(root.join("controllers").join(id).with_extension("bindings"));
    }
    // Prefer the stable USB ID even if the player supplied /dev/input/jsN.
    let stable = if device.parent() == Some(Path::new("/dev/input/by-id")) {
        device.to_owned()
    } else {
        fs::read_dir("/dev/input/by-id")
            .ok()
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
            .find(|p| fs::canonicalize(p).ok().as_ref() == Some(&target))
            .unwrap_or(target)
    };
    let mut name = stable.file_name()?.to_owned();
    name.push(".bindings");
    Some(root.join("controllers").join(name))
}

fn encode(controls: &[Control; 7]) -> String {
    let mut text = String::from("fretline-v1\n");
    for c in controls {
        match c {
            Control::Button(n) => {
                let _ = writeln!(text, "button {n}");
            }
            Control::Axis(n, sign) => {
                let _ = writeln!(text, "axis {n} {sign}");
            }
        }
    }
    text
}

fn decode(text: &str) -> Option<[Control; 7]> {
    let mut lines = text.lines();
    if lines.next()? != "fretline-v1" {
        return None;
    }
    let mut controls = Vec::with_capacity(7);
    for line in lines {
        let mut parts = line.split_whitespace();
        let c = match (parts.next(), parts.next(), parts.next(), parts.next()) {
            (Some("button"), Some(n), None, None) => Control::Button(n.parse().ok()?),
            (Some("axis"), Some(n), Some(s @ ("1" | "-1")), None) if controls.len() >= 5 => {
                Control::Axis(n.parse().ok()?, s.parse().ok()?)
            }
            _ => return None,
        };
        if controls.len() >= 7 || controls.contains(&c) {
            return None;
        }
        controls.push(c);
    }
    controls.try_into().ok()
}

impl Guitar {
    pub fn connect() -> io::Result<Self> {
        let path = device()?;
        eprintln!("Controller: {}", path.display());
        let mut file = File::open(&path)
            .map_err(|e| io::Error::new(e.kind(), format!("{}: {e}", path.display())))?;
        let profile = profile_path(&path);
        let saved = profile.as_ref().and_then(|p| {
            if std::env::var_os("FRETLINE_REMAP").as_deref() == Some(std::ffi::OsStr::new("1")) {
                return None;
            }
            match fs::read_to_string(p) {
                Ok(text) => match decode(&text) {
                    Some(c) => {
                        eprintln!("Loaded bindings: {}", p.display());
                        Some(c)
                    }
                    None => {
                        eprintln!("Incomplete or invalid bindings; mapping again.");
                        None
                    }
                },
                Err(e) => {
                    if e.kind() != io::ErrorKind::NotFound {
                        eprintln!("Cannot load bindings: {e}");
                    }
                    None
                }
            }
        });
        let mut initial_axes = BTreeMap::new();
        let controls = if let Some(controls) = saved {
            controls
        } else {
            eprintln!("Release all controls, then follow the prompts.");
            let mut list = Vec::with_capacity(7);
            for label in &LABELS[..7] {
                eprintln!("Press and release {label}");
                loop {
                    let event = Event::read(&mut file)?;
                    // Preserve resting axis values (including JS_EVENT_INIT) so Whammy
                    // can be mapped immediately in the same session.
                    if event.kind & 0x7f == 2 {
                        initial_axes.insert(event.number, event.value);
                    }
                    if let Some(c) = event.pressed()
                        && (list.len() >= 5 || matches!(c, Control::Button(_)))
                        && !list.contains(&c)
                    {
                        loop {
                            let rel = Event::read(&mut file)?;
                            if rel.kind & 0x7f == 2 {
                                initial_axes.insert(rel.number, rel.value);
                            }
                            if rel.state(c) == Some(false) {
                                break;
                            }
                        }
                        list.push(c);
                        break;
                    }
                }
            }
            let controls: [Control; 7] = list.try_into().unwrap();
            if let Some(p) = &profile {
                match crate::atomic_write(p, encode(&controls).as_bytes()) {
                    Ok(()) => eprintln!("Saved bindings: {}", p.display()),
                    Err(e) => eprintln!("Cannot save bindings (playing with this mapping): {e}"),
                }
            } else {
                eprintln!("No config directory; bindings are not saved.");
            }
            controls
        };
        Self::start_reader(file, path, profile, controls, initial_axes)
    }

    pub fn name(&self) -> &str {
        &self.name
    }

    pub fn wake_fd(&self) -> Option<BorrowedFd<'_>> {
        self.wake_rx.as_ref().map(AsFd::as_fd)
    }

    pub fn drain_wake(&mut self) {
        if let Some(rx) = &mut self.wake_rx {
            let mut buf = [0u8; 64];
            while matches!(rx.read(&mut buf), Ok(n) if n > 0) {}
        }
    }

    // The lobby only opens mapped joydev nodes; never run mapping prompts
    // while scanning, nor open the primary controller twice through aliases.
    pub fn additional(existing: &[&Guitar]) -> Vec<Self> {
        let mut found = Vec::new();
        for path in fs::read_dir("/dev/input")
            .into_iter()
            .flatten()
            .flatten()
            .map(|e| e.path())
        {
            let Some(n) = path
                .file_name()
                .and_then(|n| n.to_str())
                .and_then(|s| s.strip_prefix("js"))
            else {
                continue;
            };
            if n.is_empty()
                || !n.bytes().all(|b| b.is_ascii_digit())
                || existing.iter().any(|g| g.path == path)
            {
                continue;
            }
            let Some(profile) = profile_path(&path) else {
                continue;
            };
            let Some(controls) = fs::read_to_string(&profile).ok().and_then(|s| decode(&s)) else {
                continue;
            };
            if let Ok(g) = File::open(&path)
                .and_then(|f| Self::start_reader(f, path, Some(profile), controls, BTreeMap::new()))
            {
                found.push(g);
            }
        }
        found
    }

    fn start_reader(
        mut file: File,
        path: PathBuf,
        profile: Option<PathBuf>,
        controls: [Control; 7],
        initial_axes: BTreeMap<u8, i16>,
    ) -> io::Result<Self> {
        use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
        let path = path.canonicalize()?;
        let name = path
            .file_name()
            .and_then(|n| {
                fs::read_to_string(Path::new("/sys/class/input").join(n).join("device/name")).ok()
            })
            .map(|s| {
                s.trim()
                    .chars()
                    .filter(|c| !c.is_control())
                    .take(60)
                    .collect::<String>()
            })
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| "Guitar".into());
        let (tx, rx) = mpsc::channel();
        let (stop_rx, stop_tx) = io::pipe()?;
        let (wake_rx, mut wake_tx) = UnixStream::pair()?;
        wake_rx.set_nonblocking(true)?;
        wake_tx.set_nonblocking(true)?;
        thread::spawn(move || {
            loop {
                let mut fds = [
                    PollFd::new(file.as_fd(), PollFlags::POLLIN),
                    PollFd::new(stop_rx.as_fd(), PollFlags::POLLIN),
                ];
                match poll(&mut fds, PollTimeout::NONE) {
                    Err(nix::errno::Errno::EINTR) => continue,
                    Err(_) => break,
                    Ok(_) => {}
                }
                if fds[1]
                    .revents()
                    .is_some_and(|r| r.intersects(PollFlags::POLLIN | PollFlags::POLLHUP))
                {
                    break;
                }
                if !fds[0].revents().is_some_and(|r| {
                    r.intersects(PollFlags::POLLIN | PollFlags::POLLERR | PollFlags::POLLHUP)
                }) {
                    continue;
                }
                let Ok(event) = Event::read(&mut file) else {
                    let _ = wake_tx.write(&[1]);
                    break;
                };
                if tx.send((Instant::now(), event)).is_err() {
                    break;
                }
                let _ = wake_tx.write(&[1]);
            }
        });
        Ok(Self {
            path,
            name,
            _stop: stop_tx,
            wake_rx: Some(wake_rx),
            controls,
            down: [false; 7],
            extras: Extras::load(profile, initial_axes),
            rx,
        })
    }

    pub fn whammy(&self) -> u8 {
        self.extras.amount()
    }

    pub fn mapped_whammy(&self) -> Option<u8> {
        self.extras.whammy.map(|_| self.whammy())
    }

    pub fn take_start(&mut self) -> bool {
        std::mem::take(&mut self.extras.start_edge)
    }

    pub fn take_power(&mut self) -> bool {
        std::mem::take(&mut self.extras.power_edge)
    }

    pub fn binding_rows(&self) -> Vec<(String, String)> {
        let mut rows: Vec<_> = self
            .controls
            .iter()
            .zip(self.down)
            .map(|(&c, d)| (c.label(), if d { "PRESSED" } else { "—" }.into()))
            .collect();
        rows.push((
            self.extras
                .start
                .map(|n| Control::Button(n).label())
                .unwrap_or_else(|| "Not mapped".into()),
            if self.extras.start_down {
                "PRESSED"
            } else {
                "—"
            }
            .into(),
        ));
        rows.push((
            self.extras
                .whammy
                .map(|w| format!("Axis {} ({:+}, rest {})", w.axis, w.dir, w.rest))
                .unwrap_or_else(|| "Not mapped".into()),
            format!("{}%", self.whammy()),
        ));
        rows.push((
            self.extras
                .power
                .map(|n| Control::Button(n).label())
                .unwrap_or_else(|| "Not mapped".into()),
            if self.extras.power_down {
                "PRESSED"
            } else {
                "—"
            }
            .into(),
        ));
        rows
    }

    /// Capture one physical control; don't modify the live binding until saving succeeds.
    pub fn bind(
        &mut self,
        row: usize,
        mut cancel: impl FnMut() -> io::Result<bool>,
    ) -> Result<String, String> {
        let whammy = row == 8;
        let path = self
            .extras
            .profile
            .as_ref()
            .ok_or("No controller config path")?
            .with_extension(match row {
                0..7 => "bindings",
                7 => "start",
                8 => "whammy",
                9 => "power",
                _ => return Err("Unknown control".into()),
            });
        let baseline = self.extras.axes.clone();
        let deadline = Instant::now() + std::time::Duration::from_secs(10);
        loop {
            let remaining = deadline.saturating_duration_since(Instant::now());
            if cancel().map_err(|e| e.to_string())? {
                return Ok("Cancelled; previous binding kept.".into());
            }
            if remaining.is_zero() {
                return Ok("Mapping timed out; previous binding kept.".into());
            }
            let e = match self
                .rx
                .recv_timeout(remaining.min(std::time::Duration::from_millis(20)))
            {
                Ok(e) => e.1,
                Err(mpsc::RecvTimeoutError::Timeout) => continue,
                Err(_) => return Err("Guitar disconnected".into()),
            };
            self.extras.update(e);
            for (i, &c) in self.controls.iter().enumerate() {
                if let Some(d) = e.state(c) {
                    self.down[i] = d;
                }
            }
            if row < 7
                && let Some(c) = e.pressed()
            {
                if row < 5 && !matches!(c, Control::Button(_)) {
                    continue;
                }
                if matches!(c, Control::Button(n) if Some(n) == self.extras.start || Some(n) == self.extras.power)
                    || matches!(c, Control::Axis(n, _) if self.extras.whammy.is_some_and(|w| w.axis == n))
                {
                    return Ok(
                        "Already assigned to Start, Star power or Whammy; nothing changed.".into(),
                    );
                }
                let mut new = self.controls;
                let mut msg = format!("{} mapped to {}.", LABELS[row], c.label());
                if let Some(other) = new.iter().position(|old| *old == c) {
                    if other < 5 && !matches!(new[row], Control::Button(_)) {
                        return Ok("Cannot assign a strum axis to a fret; nothing changed.".into());
                    }
                    new.swap(row, other);
                    if row != other {
                        msg = format!("Swapped {} and {}.", LABELS[row], LABELS[other]);
                    }
                } else {
                    new[row] = c;
                }
                crate::atomic_write(&path, encode(&new).as_bytes()).map_err(|e| e.to_string())?;
                self.controls = new;
                self.down = [false; 7];
                self.down[row] = true;
                return Ok(msg);
            }
            if matches!(row, 7 | 9)
                && let Some(Control::Button(n)) = e.pressed()
            {
                if self.controls.contains(&Control::Button(n))
                    || Some(n)
                        == if row == 7 {
                            self.extras.power
                        } else {
                            self.extras.start
                        }
                {
                    return Ok(
                        "Button already assigned to another action; nothing changed.".into(),
                    );
                }
                crate::atomic_write(&path, format!("{n}\n").as_bytes())
                    .map_err(|e| e.to_string())?;
                if row == 9 {
                    self.extras.power = Some(n);
                    self.extras.power_edge = false;
                    self.extras.power_down = true;
                    return Ok("Star power mapped.".into());
                }
                self.extras.start = Some(n);
                self.extras.start_edge = false;
                self.extras.start_down = true;
                return Ok("Start mapped. Press it during play to pause.".into());
            }
            if whammy
                && e.kind == 2
                && let Some(&rest) = baseline.get(&e.number)
                && !self
                    .controls
                    .iter()
                    .any(|c| matches!(c, Control::Axis(n, _) if *n == e.number))
            {
                let delta = i32::from(e.value) - i32::from(rest);
                if delta.abs() >= 8192 {
                    let dir = delta.signum() as i16;
                    crate::atomic_write(&path, format!("{} {rest} {dir}\n", e.number).as_bytes())
                        .map_err(|e| e.to_string())?;
                    self.extras.whammy = Some(WhammyAxis {
                        axis: e.number,
                        rest,
                        dir,
                    });
                    return Ok("Whammy axis mapped.".into());
                }
            }
        }
    }

    pub fn held(&self) -> FretMask {
        let bits = self.down[..5]
            .iter()
            .enumerate()
            .fold(0u8, |mask, (i, down)| mask | (u8::from(*down) << i));
        FretMask::from_raw(bits)
    }

    pub fn strum_direction(&self) -> Option<bool> {
        match (self.down[5], self.down[6]) {
            (true, false) => Some(false),
            (false, true) => Some(true),
            _ => None,
        }
    }

    // Before/after fret masks and, for strum edges, the direction (true = down).
    // Returns whether any raw joystick event was processed.
    pub fn events(
        &mut self,
        mut input: impl FnMut(Instant, FretMask, FretMask, Option<bool>),
    ) -> io::Result<bool> {
        let mut saw_any = false;
        self.drain_wake();
        loop {
            match self.rx.try_recv() {
                Ok((when, event)) => {
                    saw_any = true;
                    self.extras.update(event);
                    let before = self.held();
                    let mut edge = None;
                    for (i, &control) in self.controls.iter().enumerate() {
                        if let Some(down) = event.state(control) {
                            if i >= 5 && down && !self.down[i] {
                                edge = Some(i == 6);
                            }
                            self.down[i] = down;
                        }
                    }
                    if edge.is_some() || self.held() != before {
                        input(when, before, self.held(), edge);
                    }
                }
                Err(TryRecvError::Empty) => return Ok(saw_any),
                Err(TryRecvError::Disconnected) => {
                    return Err(io::Error::other("guitar disconnected"));
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn optional_controls_ignore_init_and_normalize_inverted_axis() {
        let mut x = Extras {
            start: Some(9),
            whammy: Some(WhammyAxis {
                axis: 3,
                rest: 32767,
                dir: -1,
            }),
            ..Default::default()
        };
        x.update(Event {
            kind: 0x81,
            number: 9,
            value: 1,
        });
        assert!(!x.start_edge);
        x.update(Event {
            kind: 1,
            number: 9,
            value: 0,
        });
        x.update(Event {
            kind: 1,
            number: 9,
            value: 1,
        });
        assert!(std::mem::take(&mut x.start_edge));
        x.update(Event {
            kind: 1,
            number: 9,
            value: 1,
        });
        assert!(!x.start_edge);
        x.update(Event {
            kind: 2,
            number: 3,
            value: -32768,
        });
        assert_eq!(x.amount(), 100);
    }

    #[test]
    fn bluetooth_identity_is_transport_specific_and_not_a_joydev_number() {
        assert_eq!(
            bluetooth_id("0005\n", "AA:bb:00:01:02:03\n").as_deref(),
            Some("bluetooth-aabb00010203")
        );
        assert_ne!(
            bluetooth_id("0005", "AA:bb:00:01:02:03"),
            bluetooth_id("0005", "AA:bb:00:01:02:04")
        );
        assert!(bluetooth_id("0003", "AA:bb:00:01:02:03").is_none());
        assert!(bluetooth_id("0005", "../not-an-address").is_none());
    }

    #[test]
    fn profiles_round_trip_both_hat_directions_and_reject_bad_maps() {
        let controls: [Control; 7] = [
            Control::Button(0),
            Control::Button(1),
            Control::Button(2),
            Control::Button(3),
            Control::Button(4),
            Control::Axis(7, -1),
            Control::Axis(7, 1),
        ];
        let text = encode(&controls);
        assert_eq!(decode(&text), Some(controls));
        assert!(decode(&text.replace("button 2", "button 1")).is_none());
        assert!(decode(&text.replace("axis 7 -1", "axis 7 0")).is_none());
        assert!(decode("fretline-v1\nbutton 1\n").is_none());
    }

    #[test]
    fn hat_directions_do_not_double_strum_or_lose_chords() {
        let (tx, rx) = mpsc::channel();
        let (_stop_rx, stop_tx) = io::pipe().unwrap();
        let controls = [
            Control::Button(0),
            Control::Button(1),
            Control::Button(2),
            Control::Button(3),
            Control::Button(4),
            Control::Axis(7, -1),
            Control::Axis(7, 1),
        ];
        let mut guitar = Guitar {
            path: PathBuf::new(),
            name: "test".into(),
            _stop: stop_tx,
            wake_rx: None,
            controls,
            down: [false; 7],
            extras: Extras::default(),
            rx,
        };
        for (kind, number, value) in [
            (1, 0, 1),
            (1, 2, 1),
            (2, 7, -32767),
            (2, 7, -32767),
            (2, 7, 0),
            (1, 0, 0),
            (2, 7, 32767),
        ] {
            tx.send((
                Instant::now(),
                Event {
                    kind,
                    number,
                    value,
                },
            ))
            .unwrap();
        }
        let mut strums = Vec::new();
        guitar
            .events(|_, _, mask, edge| {
                if edge.is_some() {
                    strums.push(mask.raw())
                }
            })
            .unwrap();
        assert_eq!(strums, [5, 4]);
    }
}

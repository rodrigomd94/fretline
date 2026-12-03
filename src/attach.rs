//! Private local display, pull-based: the viewer asks for exactly one frame at
//! its own size after painting the previous one. Never queue gameplay history.
use std::{
    fs::{self, File},
    io::{self, IsTerminal, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
};

type Size = (u16, u16);
const LIMIT: usize = 1024 * 1024;
const WAIT: &[u8] =
    b"\x1b[2J\x1b[HP2 display: waiting for the host. Focus the original terminal to play.";

fn directory() -> io::Result<PathBuf> {
    let uid = fs::metadata("/proc/self")?.uid();
    let dir = std::env::var_os("XDG_RUNTIME_DIR")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(std::env::temp_dir)
        .join(format!("fretline-{uid}"));
    match fs::DirBuilder::new().mode(0o700).create(&dir) {
        Err(e) if e.kind() != io::ErrorKind::AlreadyExists => return Err(e),
        _ => {}
    }
    let meta = dir.symlink_metadata()?;
    if !meta.is_dir() || meta.uid() != uid || meta.mode() & 0o077 != 0 {
        return Err(io::Error::other(
            "display directory must be private and owned by this user",
        ));
    }
    Ok(dir)
}

pub struct Host {
    listener: UnixListener,
    peer: Option<Peer>,
    path: PathBuf,
    _lock: File,
}

struct Peer {
    stream: UnixStream,
    request: [u8; 4],
    read: usize,
    response: Vec<u8>,
    sent: usize,
    attached: bool,
}

impl Host {
    pub fn open() -> io::Result<Self> {
        let dir = directory()?;
        let lock = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(dir.join("host.lock"))?;
        lock.try_lock().map_err(io::Error::other)?;
        let path = dir.join("p2.sock");
        // Only the lock owner can replace a socket left by a crashed host.
        if path.exists() {
            fs::remove_file(&path)?;
        }
        let listener = UnixListener::bind(&path)?;
        listener.set_nonblocking(true)?;
        Ok(Self {
            listener,
            peer: None,
            path,
            _lock: lock,
        })
    }

    // Socket failures affect only this display. Check even when no frame is
    // requested so closing a window restores the host's split on the next tick.
    pub fn tick(&mut self, render: impl FnOnce(Size, &mut Vec<u8>) -> io::Result<()>) -> bool {
        if let Ok((stream, _)) = self.listener.accept()
            && self.peer.is_none()
            && stream.set_nonblocking(true).is_ok()
        {
            self.peer = Some(Peer {
                stream,
                request: [0; 4],
                read: 0,
                response: Vec::new(),
                sent: 0,
                attached: false,
            });
        }
        if let Some(peer) = &mut self.peer {
            if peer.tick(render).is_ok() {
                return peer.attached;
            }
            self.peer = None;
        }
        false
    }
    pub fn message(&mut self, text: &[u8]) {
        self.tick(|_, out| out.write_all(text));
    }
    pub fn waiting(&mut self) {
        self.message(WAIT);
    }
}

impl Drop for Host {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.path);
    }
}

impl Peer {
    fn tick(
        &mut self,
        render: impl FnOnce(Size, &mut Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.response.is_empty() {
            match self.stream.read(&mut self.request[self.read..]) {
                Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => self.read += n,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(()),
                Err(e) => return Err(e),
            }
            if self.read < 4 {
                return Ok(());
            }
            let [a, b, c, d] = self.request;
            let (w, h) = (u16::from_be_bytes([a, b]), u16::from_be_bytes([c, d]));
            self.attached = w >= 72 && h >= 12;
            self.response.extend_from_slice(&[0; 4]);
            if self.attached {
                render((w.min(512), h.min(200)), &mut self.response)?;
            } else {
                self.response
                    .extend_from_slice(b"\x1b[2J\x1b[HEnlarge P2 to 72 x 12.");
            }
            let len = self.response.len() - 4;
            if len > LIMIT {
                return Err(io::Error::other("display frame too large"));
            }
            self.response[..4].copy_from_slice(&(len as u32).to_be_bytes());
            self.read = 0;
            self.sent = 0;
        }
        match self.stream.write(&self.response[self.sent..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => self.sent += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if self.sent == self.response.len() {
            self.response.clear();
        }
        Ok(())
    }
}

pub fn run() -> Result<(), String> {
    if !io::stdout().is_terminal() {
        return Err("attach requires a display terminal".into());
    }
    let path = directory().map_err(|e| e.to_string())?.join("p2.sock");
    let mut stream = UnixStream::connect(path).map_err(|e| {
        format!("No couch display host: choose Couch co-op in the library first ({e}).")
    })?;
    let mut frame = Vec::new();
    let mut out = io::stdout().lock();
    let mut previous_size = None;
    let display = (|| -> io::Result<()> {
        loop {
            let (w, h) = crossterm::terminal::size()?;
            let [a, b] = w.to_be_bytes();
            let [c, d] = h.to_be_bytes();
            stream.write_all(&[a, b, c, d])?;
            let mut len = [0; 4];
            stream.read_exact(&mut len)?;
            let len = u32::from_be_bytes(len) as usize;
            if len > LIMIT {
                return Err(io::Error::other("invalid display frame"));
            }
            frame.resize(len, 0);
            stream.read_exact(&mut frame)?;
            if previous_size != Some((w, h)) {
                out.write_all(b"\x1b[2J")?;
                previous_size = Some((w, h));
            }
            out.write_all(&frame)?;
            out.flush()?;
        }
    })();
    let _ = writeln!(out, "\x1b[0m\nP2 display disconnected.");
    match display {
        Err(e)
            if matches!(
                e.kind(),
                io::ErrorKind::UnexpectedEof
                    | io::ErrorKind::BrokenPipe
                    | io::ErrorKind::ConnectionReset
            ) =>
        {
            Ok(())
        }
        result => result.map_err(|e| e.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn peer_pulls_current_frame_only_after_complete_size_request() {
        let (stream, mut client) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        let mut peer = Peer {
            stream,
            request: [0; 4],
            read: 0,
            response: Vec::new(),
            sent: 0,
            attached: false,
        };
        client.write_all(&[0, 90]).unwrap();
        peer.tick(|_, _| panic!("partial request")).unwrap();
        assert!(!peer.attached);
        client.write_all(&[0, 24]).unwrap();
        peer.tick(|size, out| {
            assert_eq!(size, (90, 24));
            out.write_all(b"current")
        })
        .unwrap();
        let mut response = [0; 11];
        client.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"\0\0\0\x07current");
        assert!(peer.attached);
        peer.tick(|_, _| panic!("slow viewer hasn't asked again"))
            .unwrap();
        drop(client);
        assert!(peer.tick(|_, _| panic!("viewer gone")).is_err());
    }
}

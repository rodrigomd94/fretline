//! Private local (or opt-in TCP/SSH-tunneled) P2 display, pull-based:
//! the viewer asks for one frame at its own size after painting the previous one.
use crossterm::{
    cursor::{Hide, Show},
    execute,
    terminal::{EnterAlternateScreen, LeaveAlternateScreen},
};
use nix::poll::{PollFd, PollFlags, PollTimeout, poll};
use std::{
    fs::{self, File},
    io::{self, IsTerminal, Read, Write},
    net::{TcpListener, TcpStream},
    os::{
        fd::{AsFd, BorrowedFd},
        unix::{
            fs::{DirBuilderExt, MetadataExt},
            net::{UnixListener, UnixStream},
        },
    },
    path::PathBuf,
};

type Size = (u16, u16);
const LIMIT: usize = 1024 * 1024;
const WAIT: &[u8] =
    b"\x1b[2J\x1b[HP2 display: waiting for the host. Focus the original terminal to play.";

enum Stream {
    Unix(UnixStream),
    Tcp(TcpStream),
}

impl Stream {
    fn set_nonblocking(&self, nonblocking: bool) -> io::Result<()> {
        match self {
            Self::Unix(s) => s.set_nonblocking(nonblocking),
            Self::Tcp(s) => {
                let _ = s.set_nodelay(true);
                s.set_nonblocking(nonblocking)
            }
        }
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self {
            Self::Unix(s) => s.read(buf),
            Self::Tcp(s) => s.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Self::Unix(s) => s.write(buf),
            Self::Tcp(s) => s.write(buf),
        }
    }

    fn flush(&mut self) -> io::Result<()> {
        match self {
            Self::Unix(s) => s.flush(),
            Self::Tcp(s) => s.flush(),
        }
    }
}

impl AsFd for Stream {
    fn as_fd(&self) -> BorrowedFd<'_> {
        match self {
            Self::Unix(s) => s.as_fd(),
            Self::Tcp(s) => s.as_fd(),
        }
    }
}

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
    tcp: Option<TcpListener>,
    peer: Option<Peer>,
    path: PathBuf,
    _lock: File,
}

struct Peer {
    stream: Stream,
    request: [u8; 4],
    read: usize,
    pending: Option<Size>,
    response: Vec<u8>,
    sent: usize,
    attached: bool,
    last_static: Option<(Size, Vec<u8>)>,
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
        // Optional opt-in TCP listener for SSH port-forwarding or trusted LAN P2 display.
        let tcp = std::env::var("FRETLINE_ATTACH_ADDR")
            .ok()
            .filter(|s| !s.trim().is_empty())
            .and_then(|addr| {
                let l = TcpListener::bind(addr.trim()).ok()?;
                l.set_nonblocking(true).ok()?;
                Some(l)
            });
        Ok(Self {
            listener,
            tcp,
            peer: None,
            path,
            _lock: lock,
        })
    }

    fn accept_if_empty(&mut self) {
        if self.peer.is_some() {
            return;
        }
        if let Ok((stream, _)) = self.listener.accept() {
            let s = Stream::Unix(stream);
            if s.set_nonblocking(true).is_ok() {
                self.peer = Some(Peer::new(s));
                return;
            }
        }
        if let Some(tcp) = &self.tcp
            && let Ok((stream, _)) = tcp.accept()
        {
            let s = Stream::Tcp(stream);
            if s.set_nonblocking(true).is_ok() {
                self.peer = Some(Peer::new(s));
            }
        }
    }

    // Socket failures affect only this display. Check even when no frame is
    // requested so closing a window restores the host's split on the next tick.
    pub fn tick(&mut self, render: impl FnOnce(Size, &mut Vec<u8>) -> io::Result<()>) -> bool {
        self.accept_if_empty();
        if let Some(peer) = &mut self.peer {
            peer.last_static = None;
            if peer.tick(render).is_ok() {
                return peer.attached;
            }
            self.peer = None;
        }
        false
    }

    /// Send a static screen (waiting/paused/results) only when the content or
    /// viewer size changes, keeping an idle viewer at 0 redraws/sec.
    pub fn message(&mut self, text: &[u8]) {
        self.accept_if_empty();
        if let Some(peer) = &mut self.peer
            && peer.tick_static(text).is_err()
        {
            self.peer = None;
        }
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
    fn new(stream: Stream) -> Self {
        Self {
            stream,
            request: [0; 4],
            read: 0,
            pending: None,
            response: Vec::new(),
            sent: 0,
            attached: false,
            last_static: None,
        }
    }

    fn read_request(&mut self) -> io::Result<Option<Size>> {
        if let Some(size) = self.pending {
            // Check whether the peer closed while we deferred a static reply.
            let mut fds = [PollFd::new(self.stream.as_fd(), PollFlags::POLLIN)];
            if let Ok(n) = poll(&mut fds, PollTimeout::ZERO)
                && n > 0
                && fds[0]
                    .revents()
                    .is_some_and(|r| r.intersects(PollFlags::POLLHUP | PollFlags::POLLERR))
            {
                return Err(io::ErrorKind::UnexpectedEof.into());
            }
            return Ok(Some(size));
        }
        match self.stream.read(&mut self.request[self.read..]) {
            Ok(0) => return Err(io::ErrorKind::UnexpectedEof.into()),
            Ok(n) => self.read += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => return Ok(None),
            Err(e) => return Err(e),
        }
        if self.read < 4 {
            return Ok(None);
        }
        let width = u16::from_be_bytes([self.request[0], self.request[1]]);
        let height = u16::from_be_bytes([self.request[2], self.request[3]]);
        self.read = 0;
        self.pending = Some((width, height));
        Ok(self.pending)
    }

    fn flush_response(&mut self) -> io::Result<()> {
        if self.response.is_empty() {
            return Ok(());
        }
        match self.stream.write(&self.response[self.sent..]) {
            Ok(0) => return Err(io::ErrorKind::WriteZero.into()),
            Ok(n) => self.sent += n,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
            Err(e) => return Err(e),
        }
        if self.sent == self.response.len() {
            self.response.clear();
            self.sent = 0;
        }
        Ok(())
    }

    fn encode_response(
        &mut self,
        (width, height): Size,
        render: impl FnOnce(Size, &mut Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        self.attached = width >= 72 && height >= 12;
        self.response.clear();
        self.response.extend_from_slice(&[0; 4]);
        if self.attached {
            render((width.min(512), height.min(200)), &mut self.response)?;
        } else {
            self.response
                .extend_from_slice(b"\x1b[2J\x1b[HEnlarge P2 to 72 x 12.");
        }
        let len = self.response.len() - 4;
        let len_u32 =
            u32::try_from(len).map_err(|_| io::Error::other("display frame too large"))?;
        if len > LIMIT {
            return Err(io::Error::other("display frame too large"));
        }
        self.response[..4].copy_from_slice(&len_u32.to_be_bytes());
        self.sent = 0;
        Ok(())
    }

    fn tick(
        &mut self,
        render: impl FnOnce(Size, &mut Vec<u8>) -> io::Result<()>,
    ) -> io::Result<()> {
        if self.response.is_empty() {
            let Some(size) = self.read_request()? else {
                return Ok(());
            };
            self.pending = None;
            self.encode_response(size, render)?;
        }
        self.flush_response()
    }

    fn tick_static(&mut self, text: &[u8]) -> io::Result<()> {
        if self.response.is_empty() {
            let Some(size) = self.read_request()? else {
                return Ok(());
            };
            if self
                .last_static
                .as_ref()
                .is_some_and(|(prev_size, prev_text)| *prev_size == size && prev_text == text)
            {
                return Ok(());
            }
            self.pending = None;
            self.encode_response(size, |_, out| out.write_all(text))?;
            self.last_static = Some((size, text.to_vec()));
        }
        self.flush_response()
    }
}

struct ViewerScreen;
impl ViewerScreen {
    fn enter() -> io::Result<Self> {
        execute!(io::stdout(), EnterAlternateScreen, Hide)?;
        Ok(Self)
    }
}
impl Drop for ViewerScreen {
    fn drop(&mut self) {
        let _ = execute!(io::stdout(), Show, LeaveAlternateScreen);
    }
}

pub fn run(addr: Option<&str>) -> Result<(), String> {
    if !io::stdout().is_terminal() {
        return Err("attach requires a display terminal".into());
    }
    let mut stream = if let Some(addr) = addr {
        let tcp = TcpStream::connect(addr).map_err(|e| {
            format!(
                "Cannot connect to couch display at {addr} (start host with FRETLINE_ATTACH_ADDR={addr}): {e}"
            )
        })?;
        let _ = tcp.set_nodelay(true);
        Stream::Tcp(tcp)
    } else {
        let path = directory().map_err(|e| e.to_string())?.join("p2.sock");
        let unix = UnixStream::connect(path).map_err(|e| {
            format!("No couch display host: choose Couch co-op in the library first ({e}).")
        })?;
        Stream::Unix(unix)
    };
    let _screen = ViewerScreen::enter().map_err(|e| e.to_string())?;
    let mut frame = Vec::new();
    let mut out = io::stdout().lock();
    let mut previous_size = None;
    let display = (|| -> io::Result<()> {
        loop {
            let (width, height) = crossterm::terminal::size()?;
            let mut req = [0u8; 4];
            req[..2].copy_from_slice(&width.to_be_bytes());
            req[2..].copy_from_slice(&height.to_be_bytes());
            stream.write_all(&req)?;
            let mut len = [0; 4];
            stream.read_exact(&mut len)?;
            let len = u32::from_be_bytes(len) as usize;
            if len > LIMIT {
                return Err(io::Error::other("invalid display frame"));
            }
            frame.resize(len, 0);
            stream.read_exact(&mut frame)?;
            if previous_size != Some((width, height)) {
                out.write_all(b"\x1b[2J")?;
                previous_size = Some((width, height));
            }
            out.write_all(&frame)?;
            out.flush()?;
        }
    })();
    drop(out);
    drop(_screen);
    println!("P2 display disconnected.");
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
        let mut peer = Peer::new(Stream::Unix(stream));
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

    #[test]
    fn static_messages_are_deduplicated_until_content_or_size_changes() {
        let (stream, mut client) = UnixStream::pair().unwrap();
        stream.set_nonblocking(true).unwrap();
        client.set_nonblocking(true).unwrap();
        let mut peer = Peer::new(Stream::Unix(stream));

        client.write_all(&[0, 80, 0, 24]).unwrap();
        peer.tick_static(b"wait").unwrap();
        let mut response = [0; 8];
        client.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"\0\0\0\x04wait");

        // Second request with identical size and static text is held without spamming.
        client.write_all(&[0, 80, 0, 24]).unwrap();
        peer.tick_static(b"wait").unwrap();
        let mut probe = [0; 1];
        assert_eq!(
            client.read(&mut probe).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );

        // Changing text immediately answers the deferred request.
        peer.tick_static(b"done").unwrap();
        client.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"\0\0\0\x04done");
    }

    #[test]
    fn tcp_stream_frames_round_trip_for_lan_or_ssh_attach() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let addr = listener.local_addr().unwrap();
        let mut client = TcpStream::connect(addr).unwrap();
        let (server, _) = listener.accept().unwrap();
        let stream = Stream::Tcp(server);
        stream.set_nonblocking(true).unwrap();
        let mut peer = Peer::new(stream);
        client.write_all(&[0, 80, 0, 24]).unwrap();
        // Wait briefly for loopback bytes to arrive.
        std::thread::sleep(std::time::Duration::from_millis(5));
        peer.tick(|size, out| {
            assert_eq!(size, (80, 24));
            out.write_all(b"tcp-ok")
        })
        .unwrap();
        let mut response = [0; 10];
        client.read_exact(&mut response).unwrap();
        assert_eq!(&response, b"\0\0\0\x06tcp-ok");
    }
}

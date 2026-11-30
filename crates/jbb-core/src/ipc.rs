//! A one-line protocol to the running app over a Unix socket, so `jbb PROD-123` from a terminal
//! and the MCP server's `jbb_open` tool can bring a card up in the window that's already open.
//!
//! Messages are single lines: `open <KEY>`, `search <text>`, `focus`, `themes` (read the themes
//! again). The app answers `ok` when it
//! took the message. The socket lives in a folder only its owner can enter and is itself 0600,
//! so other users of the machine can't send anything.

use std::io::{self, Read, Write};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use crate::model::looks_like_key;

/// The longest line read from a client; anything longer is cut and rejected.
const MAX_LINE: usize = 512;
const TIMEOUT: Duration = Duration::from_millis(800);

/// `$XDG_RUNTIME_DIR` (private per user by design) or the app's own private cache folder.
pub fn socket_dir() -> io::Result<PathBuf> {
    match std::env::var_os("XDG_RUNTIME_DIR").filter(|v| !v.is_empty()) {
        Some(d) => Ok(PathBuf::from(d)),
        None => crate::config::cache_dir(),
    }
}

pub fn socket_path() -> io::Result<PathBuf> {
    Ok(socket_dir()?.join("jira-but-bearable.sock"))
}

/// Reads one `\n`-terminated line of at most [`MAX_LINE`] bytes, all of it within [`TIMEOUT`]
/// (not per read: a client trickling bytes can't hold the listener longer).
#[cfg(unix)]
fn read_line(s: &std::os::unix::net::UnixStream) -> io::Result<String> {
    let deadline = Instant::now() + TIMEOUT;
    let mut line = Vec::new();
    let mut buf = [0u8; 128];
    let too_long = || io::Error::new(io::ErrorKind::InvalidData, "linha longa demais");
    while !line.contains(&b'\n') {
        if line.len() > MAX_LINE {
            return Err(too_long());
        }
        let left = deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "linha incompleta"));
        }
        s.set_read_timeout(Some(left))?;
        match (&*s).read(&mut buf)? {
            0 => return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "linha incompleta")),
            n => line.extend_from_slice(&buf[..n]),
        }
    }
    let end = line.iter().position(|b| *b == b'\n').unwrap_or(line.len());
    // The last read may have brought the end of a line longer than allowed.
    if end > MAX_LINE {
        return Err(too_long());
    }
    String::from_utf8(line[..end].to_vec()).map_err(|_| io::Error::new(io::ErrorKind::InvalidData, "linha não é UTF-8"))
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Message {
    Open(String),
    Search(String),
    Focus,
    /// The themes or the choice among them changed on disk (the MCP server saved them).
    Themes,
}

impl Message {
    pub fn parse(line: &str) -> Option<Self> {
        let line = line.trim();
        let (cmd, arg) = line.split_once(' ').unwrap_or((line, ""));
        let arg = arg.trim();
        match cmd {
            "open" => {
                let key = arg.to_uppercase();
                looks_like_key(&key).then_some(Self::Open(key))
            }
            "search" => Some(Self::Search(arg.to_owned())),
            "focus" => Some(Self::Focus),
            "themes" => Some(Self::Themes),
            _ => None,
        }
    }

    fn line(&self) -> String {
        match self {
            Self::Open(k) => format!("open {k}\n"),
            Self::Search(q) => format!("search {}\n", q.replace(['\n', '\r'], " ")),
            Self::Focus => "focus\n".into(),
            Self::Themes => "themes\n".into(),
        }
    }
}

/// Sends `msg` to the running app. `Err` when no app is listening or it refused the message.
#[cfg(unix)]
pub fn send(msg: &Message) -> io::Result<()> {
    let s = std::os::unix::net::UnixStream::connect(socket_path()?)?;
    s.set_write_timeout(Some(TIMEOUT))?;
    (&s).write_all(msg.line().as_bytes())?;
    let answer = read_line(&s)?;
    if answer.trim() == "ok" { Ok(()) } else { Err(io::Error::other(answer.trim().to_owned())) }
}

/// Listens on the socket on a thread of its own and hands each accepted message to
/// `on_message`. `Err(WouldBlock)` when another app already listens. Only the process holding the
/// instance lock touches the socket file, so two starting apps never pull it from each other.
#[cfg(unix)]
pub fn listen(on_message: impl Fn(Message) + Send + 'static) -> io::Result<()> {
    use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
    use std::os::unix::net::UnixListener;
    let dir = socket_dir()?;
    crate::config::private_dir(&dir)?;
    let lock = std::fs::OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .custom_flags(rustix::fs::OFlags::NOFOLLOW.bits() as i32)
        .open(dir.join("jira-but-bearable.lock"))?;
    lock.try_lock().map_err(|e| match e {
        std::fs::TryLockError::WouldBlock => io::Error::new(io::ErrorKind::WouldBlock, "jbb já está aberto"),
        std::fs::TryLockError::Error(e) => e,
    })?;
    // Holding the lock, any socket file left here is a crashed run's.
    let path = socket_path()?;
    match std::fs::remove_file(&path) {
        Err(e) if e.kind() != io::ErrorKind::NotFound => return Err(e),
        _ => {}
    }
    let listener = UnixListener::bind(&path)?;
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o600))?;
    std::thread::Builder::new().name("jbb-ipc".into()).spawn(move || {
        let _lock = lock; // held for as long as this app listens
        for stream in listener.incoming().flatten() {
            // One client at a time, each held for at most TIMEOUT and MAX_LINE bytes.
            if stream.set_write_timeout(Some(TIMEOUT)).is_err() {
                continue;
            }
            let reply = match read_line(&stream).map(|l| Message::parse(&l)) {
                Ok(Some(m)) => {
                    on_message(m);
                    "ok\n"
                }
                Ok(None) => "erro: comando desconhecido ou chave inválida\n",
                Err(_) => "erro: linha incompleta\n",
            };
            let _ = (&stream).write_all(reply.as_bytes());
        }
    })?;
    Ok(())
}

#[cfg(not(unix))]
pub fn send(_: &Message) -> io::Result<()> {
    Err(io::Error::new(io::ErrorKind::Unsupported, "sem IPC nesta plataforma"))
}

#[cfg(not(unix))]
pub fn listen(_: impl Fn(Message) + Send + 'static) -> io::Result<()> {
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_well_formed_keys_open() {
        for (line, expected) in [
            ("open pag-12\n", Some(Message::Open("PAG-12".into()))),
            ("open ../../x", None),
            ("open", None),
            ("rm -rf", None),
        ] {
            assert_eq!(Message::parse(line), expected, "{line:?}");
        }
    }

    #[cfg(unix)]
    fn read_sent(input: &[u8]) -> io::Result<String> {
        let (mut sender, receiver) = std::os::unix::net::UnixStream::pair().unwrap();
        sender.write_all(input).unwrap();
        sender.shutdown(std::net::Shutdown::Write).unwrap();
        read_line(&receiver)
    }

    #[cfg(unix)]
    #[test]
    fn ipc_reader_takes_the_first_line_up_to_512_bytes_and_requires_a_terminator() {
        let max = "x".repeat(512);
        assert_eq!(read_sent(format!("{max}\n").as_bytes()).unwrap(), max);
        assert_eq!(read_sent(b"open PAG-1\nignored\n").unwrap(), "open PAG-1");
        assert_eq!(read_sent(b"open PAG-1").unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        assert_eq!(read_sent(b"\xff\n").unwrap_err().kind(), io::ErrorKind::InvalidData);
        // Over the limit, whether the newline comes in the read that crosses it or after.
        for over in [format!("{max}x\n"), format!("{max}{max}\n")] {
            assert_eq!(read_sent(over.as_bytes()).unwrap_err().kind(), io::ErrorKind::InvalidData, "{}", over.len());
        }
    }
}

//! The host's main loop: Chrome frames in on stdin, one JSON line per message to the app over the
//! local socket, the app's one-line acknowledgement back to Chrome as a frame.
//!
//! The host holds its socket connection for as long as Chrome keeps the port open. When Chrome
//! quits or crashes, stdin closes, the host exits, and the app sees the connection close. That is
//! how the app learns Chrome is gone (plan Task 14, liveness).

use std::io::{self, BufRead, BufReader, Read, Write};

use interprocess::local_socket::Stream;

use crate::codec::{Inbound, read_frame, write_frame};
use crate::socket;

pub const REPLY_OK: &str = r#"{"ok":true}"#;
pub const REPLY_APP_NOT_RUNNING: &str = r#"{"ok":false,"error":"app_not_running"}"#;
pub const REPLY_TOO_LARGE: &str = r#"{"ok":false,"error":"message_too_large"}"#;
pub const REPLY_INVALID: &str = r#"{"ok":false,"error":"invalid_message"}"#;

/// One open connection to the app. The app answers every line with one line.
struct Link {
    stream: BufReader<Stream>,
}

impl Link {
    fn open() -> io::Result<Self> {
        Ok(Self { stream: BufReader::new(socket::connect()?) })
    }

    /// Sends one line and waits for the app's reply line. An error means the connection is dead.
    fn send(&mut self, payload: &[u8]) -> io::Result<String> {
        let writer = self.stream.get_mut();
        writer.write_all(payload)?;
        writer.write_all(b"\n")?;
        writer.flush()?;
        read_reply_line(&mut self.stream, MAX_REPLY)
    }
}

/// The app's reply is a few dozen bytes. A peer that never ends its line must not make the host
/// buffer without limit.
pub const MAX_REPLY: u64 = 1024 * 1024;

/// Reads one reply line of at most `limit` bytes (the line break counts). A longer line, a line
/// cut off by the end of the stream, or a closed stream is an error: the connection is dead.
pub fn read_reply_line<R: BufRead>(reader: &mut R, limit: u64) -> io::Result<String> {
    let mut reply = String::new();
    let read = reader.take(limit).read_line(&mut reply)?;
    if read == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    if !reply.ends_with('\n') {
        let why = if read as u64 >= limit { "reply is over the size limit" } else { "reply ended without a line break" };
        return Err(io::Error::new(io::ErrorKind::InvalidData, why));
    }
    Ok(reply.trim_end().to_string())
}

/// A message goes on the socket as one line, so it must be non-empty UTF-8 with no line break.
fn is_sendable(payload: &[u8]) -> bool {
    !payload.is_empty()
        && std::str::from_utf8(payload).is_ok()
        && !payload.iter().any(|b| matches!(b, b'\n' | b'\r'))
}

fn forward(link: &mut Option<Link>, payload: &[u8]) -> String {
    if !is_sendable(payload) {
        return REPLY_INVALID.to_string();
    }
    // Two tries: the first may hit a connection left over from an app that has since restarted.
    for _ in 0..2 {
        if link.is_none() {
            match Link::open() {
                Ok(open) => *link = Some(open),
                Err(e) => {
                    eprintln!("DIAG connect failed: {e:?}");
                    return REPLY_APP_NOT_RUNNING.to_string();
                }
            }
        }
        let attempt = link.as_mut().map(|l| l.send(payload));
        match attempt {
            Some(Ok(reply)) => return reply,
            Some(Err(e)) => {
                eprintln!("DIAG send failed: {e:?}");
                *link = None
            }
            None => *link = None,
        }
    }
    REPLY_APP_NOT_RUNNING.to_string()
}

/// Runs until Chrome closes its end of the pipe.
pub fn run<R: Read, W: Write>(mut input: R, mut output: W) -> io::Result<()> {
    let t0 = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.as_micros());
    let mut link = match Link::open() {
        Ok(l) => {
            eprintln!(
                "DIAG startup connect ok env={:?} started_us={t0}",
                std::env::var(crate::socket::OVERRIDE_ENV)
            );
            Some(l)
        }
        Err(e) => {
            let t1 = std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_micros());
            eprintln!(
                "DIAG startup connect failed: {e:?} env={:?} started_us={t0} failed_us={t1}",
                std::env::var(crate::socket::OVERRIDE_ENV)
            );
            let mut again = None;
            for i in 0..60 {
                let t = std::time::SystemTime::now()
                    .duration_since(std::time::UNIX_EPOCH)
                    .map_or(0, |d| d.as_micros());
                match Link::open() {
                    Ok(l) => {
                        eprintln!(
                            "DIAG retry {i} interprocess ok at_us={t} env={:?}",
                            std::env::var(crate::socket::OVERRIDE_ENV)
                        );
                        again = Some(l);
                        break;
                    }
                    Err(e2) => {
                        if i < 8 || i % 10 == 9 {
                            eprintln!("DIAG retry {i} interprocess failed at_us={t}: {e2:?}");
                        }
                        #[cfg(unix)]
                        if i < 8 {
                            let name = std::env::var(crate::socket::OVERRIDE_ENV).unwrap_or_default();
                            let s = std::os::unix::net::UnixStream::connect(&name);
                            eprintln!("DIAG retry {i} std unix connect right after: {:?}", s.as_ref().map(|_| ()));
                            if s.is_ok() {
                                break;
                            }
                        }
                        #[cfg(windows)]
                        if i < 8 {
                            let name = std::env::var(crate::socket::OVERRIDE_ENV).unwrap_or_default();
                            let path = format!(r"\\.\pipe\{name}");
                            let rw = std::fs::OpenOptions::new().read(true).write(true).open(&path);
                            eprintln!("DIAG retry {i} std open right after: {:?}", rw.as_ref().map(|_| ()));
                            if rw.is_ok() {
                                break;
                            }
                        }
                    }
                }
                std::thread::sleep(std::time::Duration::from_millis(if i < 20 { 5 } else { 50 }));
            }
            again
        }
    };
    loop {
        let reply = match read_frame(&mut input)? {
            Inbound::Closed => return Ok(()),
            Inbound::TooLarge { .. } => REPLY_TOO_LARGE.to_string(),
            Inbound::Message(payload) => forward(&mut link, &payload),
        };
        write_frame(&mut output, reply.as_bytes())
            .map_err(|e| io::Error::other(e.to_string()))?;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_single_line_utf8_is_sendable() {
        assert!(is_sendable(br#"{"v":1}"#));
        assert!(!is_sendable(b""));
        assert!(!is_sendable(b"{\"v\":1}\n{\"v\":1}"));
        assert!(!is_sendable(b"{\"v\":1}\r"));
        assert!(!is_sendable(&[0xff, 0xfe]));
    }

    #[test]
    fn a_reply_line_is_read_without_its_line_break() {
        let mut input = io::Cursor::new(b"{\"ok\":true}\r\nnext".to_vec());
        assert_eq!(read_reply_line(&mut input, 64).unwrap(), r#"{"ok":true}"#);
        assert_eq!(input.position(), 13, "the bytes after the line are left unread");
    }

    #[test]
    fn a_reply_over_the_limit_is_refused_and_not_buffered() {
        let endless = io::repeat(b'a');
        let mut reader = BufReader::new(endless);
        let err = read_reply_line(&mut reader, 1024).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::InvalidData);
        assert!(err.to_string().contains("size limit"), "{err}");
    }

    #[test]
    fn a_reply_exactly_at_the_limit_with_its_line_break_is_accepted() {
        let mut line = vec![b'a'; 15];
        line.push(b'\n');
        let mut input = io::Cursor::new(line);
        assert_eq!(read_reply_line(&mut input, 16).unwrap().len(), 15);
    }

    #[test]
    fn a_closed_stream_or_a_line_cut_short_is_an_error() {
        let mut empty = io::Cursor::new(Vec::new());
        assert_eq!(read_reply_line(&mut empty, 64).unwrap_err().kind(), io::ErrorKind::UnexpectedEof);
        let mut cut = io::Cursor::new(b"{\"ok\"".to_vec());
        assert_eq!(read_reply_line(&mut cut, 64).unwrap_err().kind(), io::ErrorKind::InvalidData);
    }
}

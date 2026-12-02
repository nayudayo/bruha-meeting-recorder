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
        let mut reply = String::new();
        if self.stream.read_line(&mut reply)? == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        Ok(reply.trim_end().to_string())
    }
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
                Err(_) => return REPLY_APP_NOT_RUNNING.to_string(),
            }
        }
        let attempt = link.as_mut().map(|l| l.send(payload));
        match attempt {
            Some(Ok(reply)) => return reply,
            _ => *link = None,
        }
    }
    REPLY_APP_NOT_RUNNING.to_string()
}

/// Runs until Chrome closes its end of the pipe.
pub fn run<R: Read, W: Write>(mut input: R, mut output: W) -> io::Result<()> {
    let mut link = Link::open().ok();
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
}

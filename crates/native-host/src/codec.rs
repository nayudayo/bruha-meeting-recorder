//! Chrome's Native Messaging framing: a 4-byte length, then that many bytes of UTF-8 JSON.
//! Chrome only promises that both sides agree on byte order; every supported platform is little
//! endian, so the prefix is little endian everywhere.

use std::io::{self, Read, Write};

/// What the app accepts per line (`recorder_core::messages::MAX_LINE_BYTES`). A larger frame is
/// read off the pipe and thrown away so the stream stays in step.
pub const MAX_INBOUND: usize = 65_536;
/// Chrome refuses a host reply over 1 MiB.
pub const MAX_REPLY: usize = 1024 * 1024;

#[derive(Debug, PartialEq, Eq)]
pub enum Inbound {
    Message(Vec<u8>),
    /// The frame was longer than [`MAX_INBOUND`]; its bytes were consumed and discarded.
    TooLarge {
        len: u32,
    },
    /// The peer closed the pipe between frames.
    Closed,
}

#[derive(Debug, thiserror::Error)]
pub enum CodecError {
    #[error("reply is {0} bytes, over the {MAX_REPLY} byte limit")]
    ReplyTooLarge(usize),
    #[error("i/o error: {0}")]
    Io(#[from] io::Error),
}

/// Reads one frame. `Closed` means a clean end of input; a stream that ends inside a frame is an
/// `UnexpectedEof` error.
pub fn read_frame<R: Read>(reader: &mut R) -> io::Result<Inbound> {
    let mut prefix = [0u8; 4];
    let mut filled = 0;
    while filled < prefix.len() {
        let n = reader.read(&mut prefix[filled..])?;
        if n == 0 {
            return if filled == 0 {
                Ok(Inbound::Closed)
            } else {
                Err(io::ErrorKind::UnexpectedEof.into())
            };
        }
        filled += n;
    }
    let len = u32::from_le_bytes(prefix);
    if len as usize > MAX_INBOUND {
        let copied = io::copy(&mut reader.by_ref().take(u64::from(len)), &mut io::sink())?;
        if copied < u64::from(len) {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        return Ok(Inbound::TooLarge { len });
    }
    let mut payload = vec![0u8; len as usize];
    reader.read_exact(&mut payload)?;
    Ok(Inbound::Message(payload))
}

pub fn write_frame<W: Write>(writer: &mut W, payload: &[u8]) -> Result<(), CodecError> {
    if payload.len() > MAX_REPLY {
        return Err(CodecError::ReplyTooLarge(payload.len()));
    }
    let len = u32::try_from(payload.len()).map_err(|_| CodecError::ReplyTooLarge(payload.len()))?;
    writer.write_all(&len.to_le_bytes())?;
    writer.write_all(payload)?;
    writer.flush()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn framed(payload: &[u8]) -> Vec<u8> {
        let mut out = (payload.len() as u32).to_le_bytes().to_vec();
        out.extend_from_slice(payload);
        out
    }

    #[test]
    fn a_frame_round_trips() {
        let mut wire = Vec::new();
        write_frame(&mut wire, br#"{"ok":true}"#).unwrap();
        assert_eq!(&wire[..4], &11u32.to_le_bytes());
        let got = read_frame(&mut Cursor::new(wire)).unwrap();
        assert_eq!(got, Inbound::Message(br#"{"ok":true}"#.to_vec()));
    }

    #[test]
    fn two_frames_in_a_row_are_read_in_order() {
        let mut wire = framed(b"one");
        wire.extend(framed(b"two"));
        let mut cursor = Cursor::new(wire);
        assert_eq!(read_frame(&mut cursor).unwrap(), Inbound::Message(b"one".to_vec()));
        assert_eq!(read_frame(&mut cursor).unwrap(), Inbound::Message(b"two".to_vec()));
        assert_eq!(read_frame(&mut cursor).unwrap(), Inbound::Closed);
    }

    #[test]
    fn an_empty_stream_is_a_clean_close() {
        assert_eq!(read_frame(&mut Cursor::new(Vec::new())).unwrap(), Inbound::Closed);
    }

    #[test]
    fn a_stream_cut_inside_the_prefix_or_the_body_is_an_error() {
        let cut_prefix = read_frame(&mut Cursor::new(vec![5, 0])).unwrap_err();
        assert_eq!(cut_prefix.kind(), io::ErrorKind::UnexpectedEof);
        let mut cut_body = framed(b"hello");
        cut_body.truncate(6);
        let err = read_frame(&mut Cursor::new(cut_body)).unwrap_err();
        assert_eq!(err.kind(), io::ErrorKind::UnexpectedEof);
    }

    #[test]
    fn an_oversized_inbound_frame_is_refused_and_skipped() {
        let big = vec![b'x'; MAX_INBOUND + 1];
        let mut wire = framed(&big);
        wire.extend(framed(b"next"));
        let mut cursor = Cursor::new(wire);
        assert_eq!(
            read_frame(&mut cursor).unwrap(),
            Inbound::TooLarge { len: (MAX_INBOUND + 1) as u32 }
        );
        assert_eq!(read_frame(&mut cursor).unwrap(), Inbound::Message(b"next".to_vec()));
    }

    #[test]
    fn a_frame_at_the_inbound_limit_is_accepted() {
        let at_limit = vec![b'x'; MAX_INBOUND];
        let got = read_frame(&mut Cursor::new(framed(&at_limit))).unwrap();
        assert_eq!(got, Inbound::Message(at_limit));
    }

    #[test]
    fn an_oversized_reply_is_refused() {
        let mut wire = Vec::new();
        let err = write_frame(&mut wire, &vec![b'x'; MAX_REPLY + 1]).unwrap_err();
        assert!(matches!(err, CodecError::ReplyTooLarge(n) if n == MAX_REPLY + 1));
        assert!(wire.is_empty());
    }

    #[test]
    fn a_reply_at_the_limit_is_written() {
        let mut wire = Vec::new();
        write_frame(&mut wire, &vec![b'x'; MAX_REPLY]).unwrap();
        assert_eq!(wire.len(), MAX_REPLY + 4);
    }
}

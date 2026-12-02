use serde::Deserialize;

pub const MAX_LINE_BYTES: usize = 65_536;
pub const PROTOCOL_VERSION: u8 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MsgKind {
    CallStarted,
    CallEnded,
    SpeakerChanged,
    CaptionBlock,
    Title,
    DetectorHealth,
}

/// One line from the Chrome extension. `deny_unknown_fields`: the boundary is strict.
#[derive(Debug, Clone, PartialEq, Eq, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct ExtensionMessage {
    pub v: u8,
    pub kind: MsgKind,
    pub meet_session: String,
    pub title: Option<String>,
    pub name: Option<String>,
    /// Always `None` after [`parse_line`]: D13 A keeps speaker names only, never caption text.
    pub text: Option<String>,
    pub duration_ms: Option<u32>,
    pub at: i64,
    /// Set when the line carried `text` that `parse_line` threw away, so the caller can count it.
    #[serde(skip)]
    pub text_dropped: bool,
}

#[derive(Debug, thiserror::Error)]
pub enum MsgError {
    #[error("message is {len} bytes, over the {MAX_LINE_BYTES} byte limit")]
    TooLong { len: usize },
    #[error("unsupported message version {0}, expected {PROTOCOL_VERSION}")]
    BadVersion(u8),
    #[error("meet_session is empty")]
    EmptySession,
    #[error("malformed message: {0}")]
    Malformed(#[from] serde_json::Error),
}

pub fn parse_line(line: &str) -> Result<ExtensionMessage, MsgError> {
    if line.len() > MAX_LINE_BYTES {
        return Err(MsgError::TooLong { len: line.len() });
    }
    let mut msg: ExtensionMessage = serde_json::from_str(line)?;
    if msg.v != PROTOCOL_VERSION {
        return Err(MsgError::BadVersion(msg.v));
    }
    if msg.meet_session.is_empty() {
        return Err(MsgError::EmptySession);
    }
    if msg.text.take().is_some() {
        msg.text_dropped = true;
    }
    Ok(msg)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn line(kind: &str, extra: &str) -> String {
        format!(r#"{{"v":1,"kind":"{kind}","meet_session":"abc-defg-hij","at":1000{extra}}}"#)
    }

    #[test]
    fn parses_every_supported_kind() {
        for (kind, expected) in [
            ("call_started", MsgKind::CallStarted),
            ("call_ended", MsgKind::CallEnded),
            ("speaker_changed", MsgKind::SpeakerChanged),
            ("caption_block", MsgKind::CaptionBlock),
            ("title", MsgKind::Title),
            ("detector_health", MsgKind::DetectorHealth),
        ] {
            let msg = parse_line(&line(kind, "")).unwrap();
            assert_eq!(msg.kind, expected);
            assert_eq!(msg.meet_session, "abc-defg-hij");
            assert_eq!(msg.at, 1000);
        }
    }

    #[test]
    fn reads_the_optional_fields() {
        let msg = parse_line(&line(
            "caption_block",
            r#","title":"Weekly sync","name":"Ana","duration_ms":4200"#,
        ))
        .unwrap();
        assert_eq!(msg.title.as_deref(), Some("Weekly sync"));
        assert_eq!(msg.name.as_deref(), Some("Ana"));
        assert_eq!(msg.duration_ms, Some(4200));
        assert!(!msg.text_dropped);
    }

    #[test]
    fn active_speaker_is_not_a_kind() {
        assert!(matches!(
            parse_line(&line("active_speaker", "")),
            Err(MsgError::Malformed(_))
        ));
    }

    #[test]
    fn unknown_fields_are_rejected() {
        assert!(matches!(
            parse_line(&line("title", r#","color":"red""#)),
            Err(MsgError::Malformed(_))
        ));
    }

    #[test]
    fn other_versions_are_rejected() {
        let bad = r#"{"v":2,"kind":"title","meet_session":"a","at":1}"#;
        assert!(matches!(parse_line(bad), Err(MsgError::BadVersion(2))));
    }

    #[test]
    fn a_missing_or_empty_meet_session_is_rejected() {
        let missing = r#"{"v":1,"kind":"title","at":1}"#;
        assert!(matches!(parse_line(missing), Err(MsgError::Malformed(_))));
        let empty = r#"{"v":1,"kind":"title","meet_session":"","at":1}"#;
        assert!(matches!(parse_line(empty), Err(MsgError::EmptySession)));
    }

    #[test]
    fn an_oversized_line_is_rejected_before_parsing() {
        let big = line("title", &format!(r#","title":"{}""#, "x".repeat(70 * 1024)));
        assert!(matches!(parse_line(&big), Err(MsgError::TooLong { .. })));
    }

    #[test]
    fn a_line_at_the_limit_is_still_accepted() {
        let base = line("title", r#","title":""#);
        let pad = MAX_LINE_BYTES - base.len() - 2;
        let at_limit = line("title", &format!(r#","title":"{}""#, "x".repeat(pad + 1)));
        assert_eq!(at_limit.len(), MAX_LINE_BYTES);
        assert!(parse_line(&at_limit).is_ok());
    }

    #[test]
    fn caption_text_is_dropped_and_flagged() {
        let msg = parse_line(&line(
            "caption_block",
            r#","name":"Ana","text":"secret words","duration_ms":900"#,
        ))
        .unwrap();
        assert_eq!(msg.text, None);
        assert!(msg.text_dropped);
        assert_eq!(msg.name.as_deref(), Some("Ana"));
    }

    #[test]
    fn a_client_cannot_set_text_dropped() {
        assert!(parse_line(&line("title", r#","text_dropped":true"#)).is_err());
    }

    #[test]
    fn not_json_is_malformed() {
        assert!(matches!(parse_line("hello"), Err(MsgError::Malformed(_))));
    }
}
